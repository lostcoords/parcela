//! Fixed, offline KVM test fixture. Never invoked by a Parcela CLI.
#[cfg(not(all(feature = "native", target_os = "linux", target_arch = "x86_64")))]
fn main() {
    eprintln!("Requires the native Linux x86-64 KVM review fixture");
    std::process::exit(2);
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[path = "native_review/mismatch.rs"]
mod mismatch;

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use parcela::{
        environment::supervisor::{self, Supervisor},
        process::VerifiedListener,
        review::channel::{APP_PORT, serve_guest},
    };
    use std::{fs, path::Path, time::Duration};
    use tokio::time::{interval, timeout};

    let boot = fs::read_to_string("/proc/cmdline")?;
    ensure!(
        std::env::args_os().len() == 1
            && boot.split_whitespace().any(|s| s == "parcela_review")
            && fs::read_dir("/sys/class/net")?.count() == 1
            && Path::new("/sys/class/net/lo").exists()
            && Path::new("/dev/vport0p1").exists()
            && !Path::new("/usr/bin/parcela").exists()
            && !Path::new("/usr/bin/caddy").exists(),
        "requires the isolated review guest"
    );
    let mut recipes = boot
        .split_whitespace()
        .filter_map(|field| field.strip_prefix("parcela_recipe="));
    let mode = recipes.next().context("missing offline recipe")?;
    ensure!(
        recipes.next().is_none()
            && matches!(
                mode,
                "python-http-v1" | "slow-preface-v1" | "unsolicited-open-v1" | "wrong-digest-v1"
            ),
        "unsupported offline recipe"
    );
    let mismatch = mode == "wrong-digest-v1";
    extract(&boot, mismatch)?;
    if mode == "unsolicited-open-v1" || mismatch {
        // These two test recipes run no application. Echo OPEN as a
        // protocol violation, or send proof of the rejected digest on
        // the first broker-initiated stream after a regular handshake.
        use std::io::{Read, Write};
        let mut port = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/vport0p1")?;
        port.write_all(b"PRVW0001")?;
        let mut challenge = [0; 32];
        port.read_exact(&mut challenge)?;
        port.write_all(&challenge)?;
        let mut open = [0; 23];
        port.read_exact(&mut open)?;
        ensure!(open[20..] == [1, 0, 0], "expected broker OPEN");
        if mismatch {
            open[20] = 2; // READY
            port.write_all(&open)?;
            open[20..].copy_from_slice(&[3, 0, 8]); // DATA
            port.write_all(&open)?;
            port.write_all(b"BADHASH!")?;
        } else {
            port.write_all(&open)?;
        }
        return std::future::pending().await;
    }
    let recipe = supervisor::literal(
        "app",
        &[
            "/usr/bin/python3".into(),
            "-ISB".into(),
            "/app/source/app.py".into(),
        ],
        &[("PORT".into(), APP_PORT.to_string())].into(),
        Path::new("/app"),
    );
    let mut supervisor = Supervisor::new(vec![recipe], Path::new("/runtime"))?;
    let mut tick = interval(Duration::from_millis(40));
    let listener = timeout(Duration::from_secs(5), async {
        loop {
            tick.tick().await;
            supervisor.tick(|_| Ok(()))?;
            let app = supervisor
                .children()
                .remove("app")
                .context("app not started")?;
            let identity = app.identity.context("app exited")?;
            if let Some(listener) = VerifiedListener::pin(&identity, APP_PORT)? {
                break anyhow::Ok(listener);
            }
        }
    })
    .await??;
    if mode == "slow-preface-v1" {
        // This case starts with at most two seconds of approval left.
        // Even a fast boot must not finish the handshake before expiry.
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    let channel = serve_guest(&listener);
    tokio::pin!(channel);
    let result = loop {
        tokio::select! {
            result = &mut channel => break result,
            _ = tick.tick() => {
                supervisor.tick(|_| Ok(()))?;
                ensure!(supervisor.finished().is_none(), "app exited");
            }
        }
    };
    supervisor.stop();
    while supervisor.finished().is_none() {
        tick.tick().await;
        supervisor.tick(|_| Ok(()))?;
    }
    result?;
    Ok(())
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
fn extract(boot: &str, mismatch: bool) -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use parcela::review::source::MAX_BUNDLE;
    use std::{
        fs::{self, DirBuilder, File, OpenOptions},
        io::{Read, Write},
        os::{
            fd::FromRawFd,
            unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        },
        path::Path,
    };

    // SAFETY: read-only Linux identity and process privilege queries.
    let owner = unsafe {
        libc::getuid() == 1501
            && libc::geteuid() == 1501
            && libc::getgid() == 1501
            && libc::getegid() == 1501
            && libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) == 1
    };
    let app = Path::new("/app");
    let info = app.symlink_metadata()?;
    ensure!(
        owner
            && info.is_dir()
            && info.uid() == 1501
            && info.mode() & 0o7777 == 0o700
            && app.read_dir()?.next().is_none()
            && !Path::new("/app.py").exists(),
        "private guest scratch unavailable"
    );
    let mut hashes = boot
        .split_whitespace()
        .filter_map(|s| s.strip_prefix("parcela_source_sha256="));
    let expected = hashes.next().context("missing source digest")?;
    ensure!(hashes.next().is_none(), "ambiguous source digest");
    ensure!(
        fs::read_link("/proc/self/fd/3")?
            == fs::canonicalize("/sys/firmware/qemu_fw_cfg/by_name/opt/parcela/source/raw")?,
        "missing private source"
    );
    // SAFETY: init passed sole ownership of the verified, open firmware
    // descriptor to this launcher. Close it before spawning any child.
    let input = unsafe { File::from_raw_fd(3) };
    let mut data = Vec::new();
    input.take(MAX_BUNDLE as u64 + 1).read_to_end(&mut data)?;
    if mismatch {
        verify_mismatch(&data, &mismatch::flip_bit(expected)?)?;
        ensure!(app.read_dir()?.next().is_none(), "scratch changed");
        return Ok(());
    }
    let files = recipe(&data, expected)?;
    // No project process exists yet. Both directories are new, private
    // and owned by this unprivileged guest user.
    let root = app.join("source");
    for path in [&root, &root.join("data")] {
        DirBuilder::new().mode(0o700).create(path)?;
    }
    for entry in files {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(root.join(entry.path))?;
        file.write_all(entry.bytes)?;
    }
    Ok(())
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
fn recipe<'a>(
    data: &'a [u8],
    expected: &str,
) -> anyhow::Result<Vec<parcela::review::source::Record<'a>>> {
    let files = parcela::review::source::records(data, expected)?;
    anyhow::ensure!(
        files.len() == 2
            && files[0].path == "app.py"
            && files[1].path == "data/seed.bin"
            && files.iter().all(|entry| !entry.executable),
        "unsupported guest recipe"
    );
    Ok(files)
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
fn verify_mismatch(data: &[u8], supplied: &str) -> anyhow::Result<()> {
    // Require both outcomes for the same unmodified firmware bytes.
    // Restore the broker's digest independently of any bytes read here.
    anyhow::ensure!(
        parcela::review::source::records(data, supplied).is_err(),
        "guest accepted a mismatched digest"
    );
    recipe(data, &mismatch::flip_bit(supplied)?)?;
    Ok(())
}

#[cfg(all(test, feature = "native", target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::*;
    use parcela::review::source::MAX_BUNDLE;
    use sha2::{Digest, Sha256};

    #[test]
    fn digest_diagnostic_requires_the_original_complete_recipe() -> anyhow::Result<()> {
        let bytes = b"PARCELA1\n\0\0\0\x06\0\0\0\x01\0app.pyA\0\0\0\x0d\0\0\0\x01\0data/seed.binB";
        let digest_of = |data: &[u8]| {
            Sha256::digest(data)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        let digest = digest_of(bytes);
        let fault = mismatch::flip_bit(&digest)?;
        assert_eq!(mismatch::flip_bit(&fault)?, digest);
        assert_eq!(recipe(bytes, &digest)?.len(), 2);
        verify_mismatch(bytes, &fault)?;
        assert!(verify_mismatch(bytes, &digest).is_err());
        assert!(verify_mismatch(bytes, &"0".repeat(64)).is_err());
        assert!(verify_mismatch(&bytes[..bytes.len() - 1], &fault).is_err());
        let mut changed = bytes.to_vec();
        *changed.last_mut().unwrap() ^= 1;
        assert!(verify_mismatch(&changed, &fault).is_err());
        changed.resize(MAX_BUNDLE + 1, 0);
        assert!(verify_mismatch(&changed, &fault).is_err());

        // Even a deliberately rehashed unsupported recipe or invalid
        // record must fail the positive control after restoring the bit.
        for mode in [1, 2] {
            let mut invalid = bytes.to_vec();
            invalid[17] = mode;
            let hash = digest_of(&invalid);
            assert!(verify_mismatch(&invalid, &mismatch::flip_bit(&hash)?).is_err());
        }
        Ok(())
    }
}
