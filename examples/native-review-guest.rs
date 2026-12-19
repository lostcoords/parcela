//! Fixed, offline KVM test fixture. Never invoked by a Parcela CLI.
#[cfg(not(all(feature = "native", target_os = "linux", target_arch = "x86_64")))]
fn main() {
    eprintln!("Requires the native Linux x86-64 KVM review fixture");
    std::process::exit(2);
}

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
            && boot
                .split_whitespace()
                .any(|s| s == "parcela_review_fixture")
            && fs::read_dir("/sys/class/net")?.count() == 1
            && Path::new("/sys/class/net/lo").exists()
            && Path::new("/dev/vport0p1").exists()
            && !Path::new("/usr/bin/parcela").exists()
            && !Path::new("/usr/bin/caddy").exists(),
        "requires the isolated review guest"
    );
    extract(&boot)?;
    if boot.split_whitespace().any(|s| s == "unsolicited_open") {
        // Deliberately invert the first OPEN from a real guest. Keep the
        // port alive until the broker has detected the protocol violation.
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
        port.write_all(&open)?;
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
    if boot.split_whitespace().any(|s| s == "slow_preface") {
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
fn extract(boot: &str) -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use parcela::review::source::{MAX_BUNDLE, records};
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
    let files = records(&data, expected);
    if files.is_err()
        && expected == "0".repeat(64)
        && data.starts_with(b"PARCELA1\n")
        && app.read_dir()?.next().is_none()
    {
        // Test-only diagnostic in place of the normal channel preface.
        // A failed read or early exit alone must not count as a rejection.
        OpenOptions::new()
            .write(true)
            .open("/dev/vport0p1")?
            .write_all(b"BADHASH!")?;
    }
    let files = files?;
    ensure!(
        files.len() == 2
            && files[0].path == "app.py"
            && files[1].path == "data/seed.bin"
            && files.iter().all(|entry| !entry.executable),
        "unsupported guest recipe"
    );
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
