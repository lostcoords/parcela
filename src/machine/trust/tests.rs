use super::*;
use clap::Parser;

#[derive(Parser)]
struct ClientCli {
    #[command(flatten)]
    action: Trust,
}

#[test]
fn accepts_only_one_operation_and_an_exact_lowercase_fingerprint() {
    let valid = "a1".repeat(32);
    let parse = |args: &[&str]| ClientCli::try_parse_from(args).map(|cli| cli.action);
    assert!(parse(&["trust"]).is_ok());
    assert!(parse(&["trust", "--export"]).unwrap().export);
    assert!(parse(&["trust", "--print"]).unwrap().print);
    assert_eq!(
        parse(&["trust", "--remove", &valid])
            .unwrap()
            .remove
            .as_deref(),
        Some(valid.as_str())
    );
    for invalid in ["", "../root", "aa:bc", &valid[..63], &valid.to_uppercase()] {
        assert!(parse(&["trust", "--remove", invalid]).is_err());
    }
    assert!(parse(&["trust", "--export", "--print"]).is_err());
    assert!(parse(&["trust", "--export", "--remove", &valid]).is_err());
    assert!(parse(&["trust", "--remove", &valid, "--print"]).is_err());
}

#[test]
fn passwordless_or_unknown_sudo_responses_are_not_approval() {
    assert!(password_required(b"sudo: a password is required\n"));
    for response in [
        b"".as_slice(),
        b"sudo: command not allowed\n",
        b"sudo: a password is required\nmore output",
    ] {
        assert!(!password_required(response));
    }
    let cmd = sudo();
    assert_eq!(cmd.get_program(), SUDO);
    assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["-k"]);
    assert_eq!(cmd.get_current_dir(), Some(Path::new("/")));
    assert_eq!(
        cmd.get_envs().map(|(k, _)| k).collect::<Vec<_>>(),
        ["LC_ALL", "P11_KIT_NO_USER_CONFIG", "PATH"]
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "Arch Linux with unshare, chroot, subordinate UID/GID ranges and update-ca-trust"]
fn linux_trust_store() -> Result<()> {
    if env::var_os("PARCELA_TRUST_FIXTURE").is_none() {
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
                for lib in /lib /lib64 /usr/lib /usr/lib64; do
                    if [ -d "$lib" ]; then
                        mkdir -p "/tmp$lib"
                        mount --bind "$lib" "/tmp$lib"
                        mount -o remount,bind,ro "/tmp$lib"
                    fi
                done
                mkdir -p proc run tmp root dev usr/bin usr/share/p11-kit/modules \
                    etc/ca-certificates/{trust-source/{anchors,blocklist},extracted} \
                    etc/ssl/certs/java etc/parcela/anchors usr/share/ca-certificates/trust-source/anchors
                ln -s usr/bin bin
                install -m755 /usr/bin/{bash,trust,mkdir,ln,find,update-ca-trust,openssl} usr/bin
                install -m644 /usr/share/p11-kit/modules/p11-kit-trust.module usr/share/p11-kit/modules
                mount -t proc proc /tmp/proc
                touch dev/null
                mount --bind /dev/null /tmp/dev/null
                exec env -i PATH=/usr/bin:/bin PARCELA_TRUST_FIXTURE=1 PARCELA_NO_TRUST=1 \
                    chroot /tmp /check --ignored --exact machine::trust::tests::linux_trust_store --nocapture
                "#,
                "trust-test",
            ])
            .arg(env::current_exe()?)
            .status()?;
        ensure!(status.success(), "isolated trust fixture failed");
        return Ok(());
    }
    let map = fs::read_to_string("/proc/self/uid_map")?;
    let first = map.split_whitespace().take(3).collect::<Vec<_>>();
    ensure!(
        matches!(first.as_slice(), ["0", uid, "1"] if *uid != "0")
            && env::current_exe()? == Path::new("/check")
            && identity() == (0, 0),
        "expected an isolated, unprivileged user namespace"
    );
    if env::var_os("PARCELA_NO_TRUST").is_none() {
        let err = terminal().unwrap_err().to_string();
        ensure!(err.contains("terminal"), "expected terminal refusal");
        return Ok(());
    }
    let child = Command::new("/check")
        .args([
            "--ignored",
            "--exact",
            "machine::trust::tests::linux_trust_store",
        ])
        .env_remove("PARCELA_NO_TRUST")
        .stdin(Stdio::null())
        .output()?;
    ensure!(child.status.success(), "missing terminal was accepted");
    exercise_store()
}

#[cfg(target_os = "linux")]
fn fixture_root(name: &str) -> Result<Anchor> {
    use crate::ingress::issuer::provision;
    use std::os::unix::fs::{DirBuilderExt, chown};
    let maintenance = PathBuf::from(format!("/{name}-maintenance"));
    let signer = PathBuf::from(format!("/{name}-issuer"));
    fs::DirBuilder::new().mode(0o700).create(&maintenance)?;
    fs::DirBuilder::new().mode(0o750).create(&signer)?;
    chown(&signer, None, Some(23101))?;
    provision(&maintenance, &signer, 23101)
}

#[cfg(target_os = "linux")]
fn exercise_store() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, chown, symlink};
    // A developer's release binary never supplies the privileged path.
    fs::create_dir_all(Path::new(STAGED).parent().unwrap())?;
    fs::create_dir_all(Path::new(EXECUTABLE).parent().unwrap())?;
    symlink("/check", STAGED)?;
    assert!(executable(Action::Remove).is_err());
    fs::remove_file(STAGED)?;
    fs::copy("/usr/bin/ln", STAGED)?;
    assert_eq!(executable(Action::Remove)?, STAGED);
    assert!(executable(Action::Install).is_err());
    fs::copy(STAGED, EXECUTABLE)?;
    chown(EXECUTABLE, Some(23102), None)?;
    assert!(executable(Action::Remove).is_err());
    chown(EXECUTABLE, Some(0), None)?;
    assert_eq!(executable(Action::Remove)?, EXECUTABLE);
    assert_eq!(executable(Action::Install)?, EXECUTABLE);

    let root = fixture_root("current")?;
    let digest = root.fingerprint();
    let archived = Path::new(ARCHIVE).join(format!("{digest}.crt"));
    root.write(Path::new(ANCHOR))?;
    root.write(&archived)?;
    let other = fixture_root("other")?;
    let store = Store::system()?;
    let sentinel = Path::new(store.sources).join("sentinel.crt");
    other.write(&sentinel)?;
    ensure!(
        system_command(store.update)
            .args(store.args)
            .status()?
            .success(),
        "initial trust extraction failed"
    );
    let install = TrustAdmin {
        action: Action::Install,
        fingerprint: digest.clone(),
    };
    let remove = TrustAdmin {
        action: Action::Remove,
        ..install.clone()
    };
    let user = Trust {
        print: false,
        export: false,
        remove: None,
    };
    assert_eq!(
        trust(Trust {
            print: true,
            ..user.clone()
        })?,
        ANCHOR
    );
    assert_eq!(
        trust(Trust {
            export: true,
            ..user.clone()
        })?,
        root.pem()
    );
    for failure in [
        trust(user.clone()),
        trust(Trust {
            remove: Some(digest.clone()),
            ..user
        }),
        apply_trust(install.clone()),
        apply_trust(remove.clone()),
    ] {
        assert!(
            failure
                .unwrap_err()
                .to_string()
                .contains("PARCELA_NO_TRUST")
        );
    }
    assert!(!trusted(&digest)?);
    assert!(trusted(&other.fingerprint())?);
    let source = store.source(&digest);
    symlink(&sentinel, &source)?;
    assert!(store.apply(&install).is_err());
    fs::remove_file(&source)?;
    other.write(&source)?;
    assert!(store.apply(&remove).is_err());
    Anchor::remove_matching(&source, &other.fingerprint())?;
    chown(ANCHOR, Some(23102), None)?;
    assert!(store.apply(&install).is_err());
    chown(ANCHOR, Some(0), None)?;
    fs::set_permissions(store.update, fs::Permissions::from_mode(0o777))?;
    assert!(Store::system().is_err());
    assert!(store.apply(&install).is_err());
    assert!(!source.exists());
    fs::set_permissions(store.update, fs::Permissions::from_mode(0o755))?;

    // A failed refresh must withdraw a newly written trust source.
    fs::rename("/usr/bin/trust", "/usr/bin/trust.disabled")?;
    assert!(store.apply(&install).is_err());
    assert!(!source.exists());
    fs::rename("/usr/bin/trust.disabled", "/usr/bin/trust")?;
    assert_eq!(store.apply(&install)?["changed"], true);
    assert_eq!(store.apply(&install)?["changed"], false);
    assert!(trusted(&digest)?);
    let verifies = || -> Result<bool> {
        Ok(system_command("/usr/bin/openssl")
            .args(["verify", "-CAfile", store.bundle])
            .arg(&archived)
            .output()?
            .status
            .success())
    };
    assert!(verifies()?);
    assert!(
        store
            .apply(&TrustAdmin {
                action: Action::Remove,
                fingerprint: other.fingerprint()
            })
            .is_err()
    );
    assert!(trusted(&digest)?);
    // Uninstall retires the active export but preserves the public archive.
    Anchor::remove_matching(Path::new(ANCHOR), &digest)?;
    assert!(store.apply(&install).is_err());
    assert_eq!(store.apply(&remove)?["changed"], true);
    assert!(!verifies()?);
    assert_eq!(store.apply(&remove)?["changed"], false);
    assert!(!trusted(&digest)?);

    // Retry after interruption between source removal and extraction.
    root.write(Path::new(ANCHOR))?;
    assert_eq!(store.apply(&install)?["changed"], true);
    Anchor::remove_matching(&source, &digest)?;
    assert!(trusted(&digest)?);
    assert_eq!(store.apply(&remove)?["changed"], true);
    assert!(!trusted(&digest)?);
    assert!(trusted(&other.fingerprint())?);
    // A separately managed copy must never be deleted or reported removed.
    let external = Path::new(store.sources).join("external.crt");
    root.write(&external)?;
    store.refresh()?;
    assert!(store.apply(&remove).is_err());
    assert_eq!(fs::read_to_string(external)?, root.pem());
    assert!(trusted(&digest)?);
    assert_eq!(fs::read_to_string(sentinel)?, other.pem());
    assert_eq!(fs::read_to_string(archived)?, root.pem());
    Ok(())
}
