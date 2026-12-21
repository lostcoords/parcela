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
fn sudo_authorizes_the_exact_helper_operation_interactively() {
    let request = TrustAdmin {
        action: Action::Install,
        fingerprint: "ab".repeat(32),
    };
    let cmd = request.sudo_command(EXECUTABLE);
    assert_eq!(cmd.get_program(), SUDO);
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        [
            "-k",
            "--",
            EXECUTABLE,
            "_trust",
            "install",
            &request.fingerprint
        ]
    );
    assert_eq!(cmd.get_current_dir(), Some(Path::new("/")));
    assert_eq!(
        cmd.get_envs().map(|(k, _)| k).collect::<Vec<_>>(),
        ["LC_ALL", "P11_KIT_NO_USER_CONFIG", "PATH"]
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "Arch, Debian or Fedora with unshare, chroot, subordinate IDs and system CA tools"]
fn linux_trust_store() -> Result<()> {
    if env::var_os("PARCELA_TRUST_FIXTURE").is_none() {
        let fixture = r#"
                # The isolated signer fixture requires group traversal even under umask 077.
                umask 022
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
                    etc/ssl/certs/java etc/parcela/anchors
                ln -s usr/bin bin
                install -m755 /usr/bin/{bash,mkdir,ln,find,cat,openssl} usr/bin
                if [[ $2 == arch || $2 == redhat* ]]; then
                    install -m755 /usr/bin/trust usr/bin
                    install -m644 /usr/share/p11-kit/modules/p11-kit-trust.module usr/share/p11-kit/modules
                fi
                case "$2" in
                    arch)
                        mkdir -p etc/ca-certificates/{trust-source/{anchors,blocklist},extracted} \
                            usr/share/ca-certificates/trust-source/anchors
                        install -m755 /usr/bin/update-ca-trust usr/bin
                        ;;
                    debian)
                        mkdir -p usr/sbin usr/local/share/ca-certificates usr/share/ca-certificates
                        install -m755 /usr/bin/{sh,basename,chmod,mktemp,mv,readlink,rm,sed,sort,test,tr,wc} usr/bin
                        install -m755 /usr/sbin/update-ca-certificates usr/sbin
                        # Never import the builder's roots, configuration or update hooks.
                        touch etc/ca-certificates.conf
                        ;;
                    debian-stub)
                        mkdir -p usr/sbin usr/local/share/ca-certificates
                        printf '%s\n' '#!/bin/bash -e' '[[ $# = 0 ]]' \
                            'cat /usr/local/share/ca-certificates/*.crt > /etc/ssl/certs/ca-certificates.crt' \
                            > usr/sbin/update-ca-certificates
                        chmod 755 usr/sbin/update-ca-certificates
                        ;;
                    redhat)
                        mkdir -p etc/pki/ca-trust/{source/{anchors,blocklist},extracted/{edk2,java,openssl,pem}} \
                            etc/pki/tls/certs usr/share/pki/ca-trust-source/anchors
                        install -m755 /usr/bin/{sh,basename,readlink,rm,update-ca-trust} usr/bin
                        ;;
                    redhat-stub)
                        mkdir -p etc/pki/ca-trust/{source/anchors,extracted/pem}
                        sed -i 's|^x-init-reserved:.*|x-init-reserved: paths=/etc/pki/ca-trust/source|' \
                            usr/share/p11-kit/modules/p11-kit-trust.module
                        printf '%s\n' '#!/bin/bash -e' '[[ $# = 1 && $1 = extract ]]' \
                            'trust extract --overwrite --comment --format=pem-bundle --filter=ca-anchors --purpose=server-auth /etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem' \
                            > usr/bin/update-ca-trust
                        chmod 755 usr/bin/update-ca-trust
                        ;;
                    *) exit 1 ;;
                esac
                mount -t proc proc /tmp/proc
                touch dev/null
                mount --bind /dev/null /tmp/dev/null
                exec env -i PATH=/usr/sbin:/usr/bin:/bin PARCELA_TRUST_FIXTURE=1 PARCELA_NO_TRUST=1 \
                    chroot /tmp /check --ignored --exact machine::trust::tests::linux_trust_store --nocapture
                "#;
        let drivers: &[&str] = if Path::new("/usr/sbin/update-ca-certificates").is_file() {
            &["debian"]
        } else if Path::new("/etc/pki/ca-trust/source/anchors").is_dir() {
            &["redhat"]
        } else {
            &["arch", "debian-stub", "redhat-stub"]
        };
        for driver in drivers {
            eprintln!("Isolated Linux trust fixture ({driver})");
            let status = Command::new("unshare")
                .args([
                    "--user",
                    "--map-auto",
                    "--map-root-user",
                    "--net",
                    "--mount",
                    "--pid",
                    "--fork",
                    "--mount-proc",
                    "/bin/bash",
                    "-euc",
                    fixture,
                    "trust-test",
                ])
                .arg(env::current_exe()?)
                .arg(driver)
                .status()?;
            ensure!(status.success(), "isolated {driver} trust fixture failed");
        }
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
    let check_trust = |expected: bool| -> Result<()> {
        assert_eq!(trusted(&digest)?, expected);
        assert!(trusted(&other.fingerprint())?);
        assert_eq!(fs::read_to_string(&sentinel)?, other.pem());
        for (certificate, accepted) in [(&archived, expected), (&sentinel, true)] {
            let status = system_command("/usr/bin/openssl")
                .args(["verify", "-CAfile", store.bundle])
                .arg(certificate)
                .output()?
                .status;
            assert_eq!(status.success(), accepted, "{}", certificate.display());
        }
        Ok(())
    };
    check_trust(false)?;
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

    // The utility can fail after updating the bundle. A successful rollback
    // must withdraw the new source and actually undo the extracted trust.
    fs::rename(store.update, "/extract")?;
    fs::write(
        store.update,
        r#"#!/bin/bash -e
if [[ ! -e /failed ]]; then
    /extract "$@"
    : > /failed
    exit 1
fi
[[ -e /stale ]] || /extract "$@"
"#,
    )?;
    fs::set_permissions(store.update, fs::Permissions::from_mode(0o755))?;
    let error = store.apply(&install).unwrap_err();
    assert!(error.to_string().contains("CA store refresh failed"));
    assert!(!source.exists());
    check_trust(false)?;
    fs::remove_file("/failed")?;
    File::create("/stale")?;
    let error = store.apply(&install).unwrap_err();
    assert!(error.to_string().contains("verify the system CA store"));
    assert!(!source.exists());
    check_trust(true)?;
    fs::rename("/extract", store.update)?;
    assert_eq!(store.apply(&remove)?["changed"], true);
    check_trust(false)?;

    assert_eq!(store.apply(&install)?["changed"], true);
    assert_eq!(store.apply(&install)?["changed"], false);
    assert_eq!(fs::read_to_string(&source)?, root.pem());
    check_trust(true)?;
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
    assert!(!source.exists());
    assert_eq!(store.apply(&remove)?["changed"], false);
    check_trust(false)?;

    // Retry after interruption between source removal and extraction.
    root.write(Path::new(ANCHOR))?;
    assert_eq!(store.apply(&install)?["changed"], true);
    fs::rename(store.update, "/extract")?;
    fs::write(store.update, "#!/bin/bash\nexit 1\n")?;
    fs::set_permissions(store.update, fs::Permissions::from_mode(0o755))?;
    assert!(store.apply(&remove).is_err());
    assert!(!source.exists());
    check_trust(true)?;
    fs::rename("/extract", store.update)?;
    assert_eq!(store.apply(&remove)?["changed"], true);
    check_trust(false)?;
    // A separately managed copy must never be deleted or reported removed.
    assert_eq!(store.apply(&install)?["changed"], true);
    let external = Path::new(store.sources).join("external.crt");
    root.write(&external)?;
    store.refresh()?;
    assert!(store.apply(&remove).is_err());
    assert!(!source.exists());
    assert!(store.apply(&remove).is_err());
    assert_eq!(store.apply(&install)?["managed"], false);
    assert_eq!(fs::read_to_string(external)?, root.pem());
    check_trust(true)?;
    assert_eq!(fs::read_to_string(archived)?, root.pem());
    Ok(())
}

#[test]
fn preview_keeps_the_full_fingerprint_in_color_and_plain_text() {
    for (action, title) in [
        (Action::Install, "Trust the Parcela root CA"),
        (Action::Remove, "Remove trust for the Parcela root CA"),
    ] {
        let request = TrustAdmin {
            action,
            fingerprint: "0a".repeat(32),
        };
        for (color, width) in [(true, 100), (false, 48)] {
            let preview = request.preview(View { color, width }, "System keychain");
            assert_eq!(preview.contains('\x1b'), color);
            for part in [
                title,
                "System keychain",
                "SHA-256",
                &request.fingerprint,
                "all users",
            ] {
                assert!(preview.contains(part));
            }
            if width == 48 {
                assert!(preview.contains("SHA-256\n    "));
            }
        }
    }
}
