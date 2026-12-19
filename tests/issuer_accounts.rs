//! Run explicitly on Linux with subordinate UIDs and GIDs. No sudo, host
//! accounts, TCP listeners or system trust changes. All writes live inside a
//! throwaway tmpfs under a new mount, process, user and network namespace.
#![cfg(target_os = "linux")]

use anyhow::{Result, bail, ensure};
use parcela::ingress::issuer::{Anchor, Client, Signer, provision, rotate_intermediate};
use std::{
    env, fs,
    io::{ErrorKind, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt, chown},
        process::CommandExt,
    },
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
use tokio::net::UnixListener;

const SIGNER: u32 = 23101;
const EDGE: u32 = 23102;
const OTHER: u32 = 23103;
use uuid::Uuid;

const BINDING: Uuid = Uuid::from_u128(42);
const NAME: &str = "shop-k4h7nv2q5z.localhost";
const SOCKET: &str = "/run/issue.sock";

#[test]
#[ignore = "Linux with unshare, chroot and subordinate UID/GID ranges"]
fn machine_issuer() -> Result<()> {
    if env::var_os("PARCELA_ISSUER_FIXTURE").is_none() {
        let status = Command::new("unshare")
            .args([
                "--user", "--map-auto", "--map-root-user", "--net", "--mount", "--pid",
                "--fork", "--mount-proc", "/bin/bash", "-euc",
                r#"
                mount --make-rprivate /
                exec 3<"$1"
                mount -t tmpfs -o mode=0755 tmpfs /tmp
                cd /tmp
                install -m755 /proc/self/fd/3 /tmp/check
                exec 3<&-
                # The host root belongs to an unmapped UID. Give the
                # fixture a complete, admin-owned root in its own namespace.
                for lib in /lib /lib64 /usr/lib /usr/lib64; do
                    if [ -d "$lib" ]; then
                        mkdir -p "/tmp$lib"
                        mount --bind "$lib" "/tmp$lib"
                        mount -o remount,bind,ro "/tmp$lib"
                    fi
                done
                mkdir proc issuer
                mount -t proc proc /tmp/proc
                mount -t tmpfs -o mode=0711,size=256k tmpfs /tmp/issuer
                exec env -i PATH=/usr/bin:/bin PARCELA_ISSUER_FIXTURE=1                     chroot /tmp /check --ignored --exact machine_issuer --nocapture
                "#,
                "issuer-test",
            ])
            .arg(env::current_exe()?)
            .status()?;
        ensure!(status.success(), "isolated issuer fixture failed");
        return Ok(());
    }
    let map = fs::read_to_string("/proc/self/uid_map")?;
    let first = map.split_whitespace().take(3).collect::<Vec<_>>();
    ensure!(
        matches!(first.as_slice(), ["0", uid, "1"] if *uid != "0")
            && env::current_exe()? == Path::new("/check"),
        "expected an isolated, unprivileged user namespace"
    );
    // SAFETY: geteuid has no arguments or failure case.
    let uid = unsafe { libc::geteuid() };
    if uid == 0 {
        admin()
    } else {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(service(uid))
    }
}

fn as_user(uid: u32) -> Command {
    let mut child = Command::new("/check");
    child
        .uid(uid)
        .gid(uid)
        .args(["--ignored", "--exact", "machine_issuer", "--nocapture"]);
    child
}

fn admin() -> Result<()> {
    let maintenance = Path::new("/maintenance");
    let issuer = Path::new("/issuer");
    fs::DirBuilder::new().mode(0o700).create(maintenance)?;
    fs::DirBuilder::new().mode(0o711).create("/run")?;
    chown("/run", Some(SIGNER), None)?;
    assert!(provision(maintenance, issuer, 0).is_err());
    fs::set_permissions(issuer, fs::Permissions::from_mode(0o700))?;
    assert!(provision(maintenance, issuer, SIGNER).is_err());
    chown(issuer, None, Some(SIGNER))?;
    fs::set_permissions(issuer, fs::Permissions::from_mode(0o750))?;
    assert!(!maintenance.join("root.pem").exists());
    let root = provision(maintenance, issuer, SIGNER)?;
    assert!(Signer::open(issuer).is_err());
    root.write(Path::new("/ca.pem"))?;
    let bundle = issuer.join("issuer.pem");
    let before = fs::read(&bundle)?;
    let metadata = bundle.metadata()?;
    assert_eq!(metadata.uid(), 0);
    assert_eq!(metadata.gid(), SIGNER);
    assert_eq!(metadata.mode() & 0o7777, 0o440);
    assert!(provision(maintenance, issuer, OTHER).is_err());
    assert_eq!(
        provision(maintenance, issuer, SIGNER)?.fingerprint(),
        root.fingerprint()
    );
    // Never parse a signer-writable key during administrator reconciliation.
    chown(&bundle, Some(SIGNER), None)?;
    assert!(rotate_intermediate(maintenance, issuer, SIGNER).is_err());
    chown(&bundle, Some(0), None)?;
    fs::set_permissions(&bundle, fs::Permissions::from_mode(0o460))?;
    assert!(rotate_intermediate(maintenance, issuer, SIGNER).is_err());
    fs::set_permissions(&bundle, fs::Permissions::from_mode(0o440))?;
    assert_eq!(fs::read(&bundle)?, before);
    let mut filler = fs::File::create("/issuer/full")?;
    let err = filler.write_all(&vec![0; 512 * 1024]).unwrap_err();
    assert_eq!(err.raw_os_error(), Some(libc::ENOSPC));
    drop(filler);
    let failed = rotate_intermediate(maintenance, issuer, SIGNER);
    assert_eq!(
        failed
            .err()
            .unwrap()
            .downcast_ref::<std::io::Error>()
            .unwrap()
            .kind(),
        ErrorKind::StorageFull
    );
    assert_eq!(fs::read(&bundle)?, before);
    fs::remove_file("/issuer/full")?;
    assert_eq!(issuer.read_dir()?.count(), 1);

    // Grant directory traversal only. The key must enforce its own boundary.
    fs::set_permissions(issuer, fs::Permissions::from_mode(0o711))?;
    let mut signer = as_user(SIGNER).spawn()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !Path::new("/run/ready").exists() {
        ensure!(
            Instant::now() < deadline && signer.try_wait()?.is_none(),
            "signer unavailable"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut owner = as_user(EDGE).spawn()?;
    let mut outsider = as_user(OTHER).spawn()?;
    ensure!(
        owner.wait()?.success() && outsider.wait()?.success(),
        "wrong peer decision"
    );
    signer.kill()?;
    signer.wait()?;
    let after = rotate_intermediate(maintenance, issuer, SIGNER)?;
    assert_ne!(fs::read(bundle)?, before);
    assert_eq!(after.fingerprint(), root.fingerprint());
    Ok(())
}

async fn service(uid: u32) -> Result<()> {
    assert_eq!(
        fs::read("/maintenance/root.pem").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    if uid == SIGNER {
        let issuer = Path::new("/issuer");
        let bundle = issuer.join("issuer.pem");
        assert_eq!(
            fs::write(&bundle, []).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            fs::set_permissions(&bundle, fs::Permissions::from_mode(0o600))
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            fs::remove_file(&bundle).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        for mixed in [0, SIGNER] {
            let signer = Signer::open(issuer)?;
            let bad = UnixListener::bind(format!("/run/bad-{mixed}"))?;
            assert!(signer.serve(bad, mixed, |_, _| Ok(false)).await.is_err());
        }
        let signer = Signer::open(issuer)?;
        let socket = UnixListener::bind(SOCKET)?;
        // Deliberately grant both peers transport access inside the namespace
        // to verify that the issuer independently authenticates the requester.
        fs::set_permissions(SOCKET, fs::Permissions::from_mode(0o666))?;
        fs::write("/run/ready", [])?;
        return signer
            .serve(socket, EDGE, |name, binding| {
                Ok(name == NAME && binding == BINDING)
            })
            .await;
    }
    assert_eq!(
        fs::read("/issuer/issuer.pem").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert!(Signer::open(Path::new("/issuer")).is_err());
    let anchor = Anchor::read(Path::new("/ca.pem"), 0)?;
    let client = Client::new(SOCKET.into(), SIGNER, anchor);
    #[allow(deprecated, reason = "fixture uses the configured TLS provider")]
    let provider = rustls::ServerConfig::builder().crypto_provider().clone();
    match uid {
        EDGE => {
            let certificate = client.issue(NAME, BINDING, &provider).await?;
            assert_eq!(certificate.hostname(), NAME);
            assert!(client.issue(NAME, Uuid::new_v4(), &provider).await.is_err());
            assert!(
                client
                    .issue("unknown.localhost", BINDING, &provider)
                    .await
                    .is_err()
            );
        }
        OTHER => {
            assert!(tokio::net::UnixStream::connect(SOCKET).await.is_ok());
            assert!(client.issue(NAME, BINDING, &provider).await.is_err());
        }
        _ => bail!("unexpected fixture identity"),
    }
    Ok(())
}
