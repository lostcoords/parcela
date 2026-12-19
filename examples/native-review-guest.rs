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
    ensure!(recipes.next().is_none(), "ambiguous offline recipe");
    let diagnostic = extract(&boot, mode)?;
    if mode == "unsolicited-open-v1" || diagnostic.is_some() {
        // These test recipes run no application. Echo OPEN as a
        // protocol violation, or send proof of rejected input on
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
        if let Some(marker) = diagnostic {
            open[20] = 2; // READY
            port.write_all(&open)?;
            open[20..].copy_from_slice(&[3, 0, 8]); // DATA
            port.write_all(&open)?;
            port.write_all(marker)?;
        } else {
            port.write_all(&open)?;
        }
        return std::future::pending().await;
    }
    let command = match mode {
        "static-site-v1" => vec![
            "/usr/bin/python3".into(),
            "-ISB".into(),
            "-c".into(),
            include_str!("native_review/static_site.py").into(),
        ],
        "vite-hmr-v1" => vec!["/usr/bin/node".into(), "/vite/serve.mjs".into()],
        "python-http-v1" | "slow-preface-v1" => vec![
            "/usr/bin/python3".into(),
            "-ISB".into(),
            "/app/source/app.py".into(),
        ],
        _ => anyhow::bail!("unsupported offline recipe"),
    };
    let mut inputs = std::collections::BTreeMap::from([("PORT".into(), APP_PORT.to_string())]);
    if mode == "vite-hmr-v1" {
        inputs.insert("TMPDIR".into(), "/runtime".into());
    }
    let recipe = supervisor::literal("app", &command, &inputs, Path::new("/app"));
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
fn extract(boot: &str, mode: &str) -> anyhow::Result<Option<&'static [u8; 8]>> {
    use anyhow::{Context, ensure};
    use parcela::review::source::MAX_BUNDLE;
    use std::{
        fs::{self, File},
        io::Read,
        os::{fd::FromRawFd, unix::fs::MetadataExt},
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
    let files = match mode {
        "wrong-digest-v1" => {
            verify_mismatch(&data, &mismatch::flip_bit(expected)?)?;
            ensure!(app.read_dir()?.next().is_none(), "scratch changed");
            return Ok(Some(b"BADHASH!"));
        }
        "missing-index-v1" => {
            // Require a valid export and the specific missing entry. A
            // corrupt bundle or an early guest exit cannot pass this test.
            let files = parcela::review::source::records(&data, expected)?;
            ensure!(files.len() == 1 && files[0].path == "readme.txt" && !files[0].executable);
            ensure!(static_site(&files).is_err(), "accepted a missing index");
            ensure!(app.read_dir()?.next().is_none(), "scratch changed");
            return Ok(Some(b"NOINDEX!"));
        }
        "static-site-v1" | "vite-hmr-v1" => {
            let files = parcela::review::source::records(&data, expected)?;
            if mode == "static-site-v1" {
                static_site(&files)?;
            } else {
                vite_recipe(&files)?;
            }
            files
        }
        "python-http-v1" | "slow-preface-v1" | "unsolicited-open-v1" => {
            python_recipe(&data, expected)?
        }
        _ => anyhow::bail!("unsupported offline recipe"),
    };
    write_source(app, &files)?;
    Ok(None)
}

/// The full bundle and recipe were verified before creating any path.
/// No project process exists yet. Create each private directory exactly
/// once, parent first, and never accept a preexisting tree.
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
fn write_source(
    app: &std::path::Path,
    files: &[parcela::review::source::Record<'_>],
) -> anyhow::Result<()> {
    use std::{
        collections::BTreeSet,
        fs::{DirBuilder, OpenOptions},
        io::Write,
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        path::Path,
    };
    let root = app.join("source");
    let directories: BTreeSet<_> = files
        .iter()
        .flat_map(|entry| Path::new(entry.path).ancestors().skip(1))
        .collect();
    for directory in directories {
        DirBuilder::new().mode(0o700).create(root.join(directory))?;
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
fn static_site(files: &[parcela::review::source::Record<'_>]) -> anyhow::Result<()> {
    use anyhow::ensure;
    ensure!(
        files.iter().any(|f| f.path == "index.html"),
        "missing index.html"
    );
    for entry in files {
        // Only literal URL paths from the operator-selected public tree.
        // Do not expose hidden files, source maps or project metadata.
        ensure!(
            !entry.executable
                && entry.path.split('/').all(|part| !part.is_empty()
                    && !part.starts_with('.')
                    && part.bytes().all(
                        |b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'~')
                    ))
                && matches!(
                    std::path::Path::new(entry.path)
                        .extension()
                        .and_then(|s| s.to_str()),
                    Some(
                        "html"
                            | "css"
                            | "js"
                            | "mjs"
                            | "wasm"
                            | "png"
                            | "jpg"
                            | "jpeg"
                            | "webp"
                            | "avif"
                            | "gif"
                            | "ico"
                            | "svg"
                            | "woff"
                            | "woff2"
                    )
                ),
            "unsupported static file"
        );
    }
    Ok(())
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
fn vite_recipe(files: &[parcela::review::source::Record<'_>]) -> anyhow::Result<()> {
    anyhow::ensure!(
        files.len() == 2
            && files[0].path == "index.html"
            && files[1].path == "main.js"
            && files.iter().all(|entry| !entry.executable),
        "expected only non-executable index.html and main.js"
    );
    Ok(())
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
fn python_recipe<'a>(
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
    python_recipe(data, &mismatch::flip_bit(supplied)?)?;
    Ok(())
}

#[cfg(all(test, feature = "native", target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::*;
    use parcela::review::source::{MAX_BUNDLE, Record};
    use sha2::{Digest, Sha256};

    #[test]
    fn static_recipe_publishes_only_a_complete_web_tree() -> anyhow::Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt};
        let entry = |path| Record {
            path,
            executable: false,
            bytes: b"fixture",
        };
        let files = [
            entry("assets/cards/tag.svg"),
            entry("assets/theme.css"),
            entry("index.html"),
            entry("main-a1_b.mjs"),
        ];
        static_site(&files)?;
        static_site(&[entry("index.html")])?;
        assert!(static_site(&[entry("preview/index.html")]).is_err());
        let mut executable = entry("main.js");
        executable.executable = true;
        assert!(static_site(&[entry("index.html"), executable]).is_err());
        for extra in [
            "app.py",
            ".state/key.js",
            "assets/.env.css",
            "assets/a%20b.js",
            "x#y.css",
            "a?b.js",
            "bundle.js.map",
            "package.json",
            "image",
        ] {
            assert!(
                static_site(&[entry("index.html"), entry(extra)]).is_err(),
                "{extra}"
            );
        }
        let app = tempfile::tempdir()?;
        write_source(app.path(), &files)?;
        let root = app.path().join("source");
        for entry in files.iter() {
            let file = root.join(entry.path);
            assert_eq!(fs::read(&file)?, entry.bytes);
            assert_eq!(file.metadata()?.permissions().mode() & 0o777, 0o600);
            assert_eq!(
                file.parent().unwrap().metadata()?.permissions().mode() & 0o777,
                0o700
            );
        }
        assert!(write_source(app.path(), &files).is_err());
        let fresh = tempfile::tempdir()?;
        std::os::unix::fs::symlink(&root, fresh.path().join("source"))?;
        assert!(write_source(fresh.path(), &[entry("new.js")]).is_err());
        assert!(!root.join("new.js").exists());
        Ok(())
    }

    #[test]
    fn vite_recipe_rejects_config_and_extra_files() {
        let entry = |path, executable| Record {
            path,
            executable,
            bytes: b"fixture",
        };
        let files = || [entry("index.html", false), entry("main.js", false)];
        assert!(vite_recipe(&files()).is_ok());
        assert!(vite_recipe(&files()[..1]).is_err());
        assert!(vite_recipe(&[entry("index.html", false), entry("main.js", true)]).is_err());
        let mut project = Vec::from(files());
        project.push(entry("vite.config.js", false));
        assert!(vite_recipe(&project).is_err());
    }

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
        assert_eq!(python_recipe(bytes, &digest)?.len(), 2);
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
