//! macOS administrator trust is distinct from certificate presence. Keep
//! an exact, protected public receipt so removal can finish after interruption
//! without adopting another administrator's copy of the same root.
use super::*;
use crate::{machine::policy::digest, state::private::Lock};

const SECURITY: &str = "/usr/bin/security";
const KEYCHAIN: &str = "/Library/Keychains/System.keychain";

#[derive(Clone, Copy)]
pub(super) struct Store {
    pub(super) label: &'static str,
}

fn config() -> Result<&'static Path> {
    Path::new(ANCHOR).parent().context("missing CA directory")
}

fn marker(fingerprint: &str) -> Result<PathBuf> {
    Ok(config()?.join(format!("trust-{fingerprint}.crt")))
}

/// Ask Security.framework for exactly this root, in the administrator
/// domain. Unknown, denied and broader permissions are never overwritten.
fn tls_setting(anchor: &Anchor) -> Result<bool> {
    let cert = pem::parse(anchor.pem())?;
    let der = cert.contents();
    unsafe extern "C" {
        fn parcela_admin_tls(der: *const u8, length: usize) -> i32;
    }
    // SAFETY: der is a live, immutable byte slice for the entire call.
    match unsafe { parcela_admin_tls(der.as_ptr(), der.len()) } {
        0 => Ok(false),
        1 => Ok(true),
        2 => anyhow::bail!("existing administrator trust settings differ from Parcela TLS trust"),
        status => anyhow::bail!("macOS security could not read administrator trust ({status})"),
    }
}

fn security() -> Result<Command> {
    protected_executable(Path::new(SECURITY))?;
    admin_file(Path::new(KEYCHAIN))?;
    let mut command = system_command(SECURITY);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

fn installed(fingerprint: &str) -> Result<bool> {
    // Check only the fixed System keychain. Never consult the login
    // keychain, localized names or the user's keychain search list.
    let mut child = security()?
        .args(["find-certificate", "-a", "-p", KEYCHAIN])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .context("no certificate output")?
        .take(MAX_BUNDLE + 1)
        .read_to_end(&mut bytes);
    let status = child.wait()?;
    read?;
    ensure!(
        status.success() && bytes.len() as u64 <= MAX_BUNDLE,
        "cannot inspect System.keychain"
    );
    let certs = pem::parse_many(&bytes)?;
    ensure!(
        (bytes.is_empty() || !certs.is_empty())
            && certs.iter().all(|cert| cert.tag() == "CERTIFICATE"),
        "invalid system certificate list"
    );
    Ok(certs.iter().any(|c| digest(c.contents()) == fingerprint))
}

fn trusted_pair(anchor: &Anchor) -> Result<bool> {
    if !tls_setting(anchor)? {
        return Ok(false);
    }
    ensure!(
        installed(&anchor.fingerprint())?,
        "administrator TLS rule has no matching System keychain certificate"
    );
    Ok(true)
}

// A receipt authorizes deletion. An interrupted or failed import may
// leave material that requires inspection, but never that authority.
fn confirm_import(
    anchor: &Anchor,
    receipt: &Path,
    success: bool,
    verify: impl FnOnce(&Anchor) -> Result<bool>,
) -> Result<()> {
    ensure!(
        success && verify(anchor)?,
        "TLS root import unconfirmed, inspect administrator trust and the System keychain"
    );
    anchor.write(receipt)
}

impl Store {
    pub(super) fn system() -> Result<Self> {
        Ok(Self {
            label: "macOS System keychain (TLS only)",
        })
    }

    pub(super) fn contains(self, fingerprint: &str) -> Result<bool> {
        let request = TrustAdmin {
            action: Action::Remove,
            fingerprint: fingerprint.to_owned(),
        };
        trusted_pair(&request.anchor()?)
    }

    pub(super) fn inspect(self, request: &TrustAdmin) -> Result<State> {
        let path = marker(&request.fingerprint)?;
        let managed = exists(&path)?;
        if managed {
            admin_file(&path)?;
            ensure!(
                Anchor::read(&path, 0)?.fingerprint() == request.fingerprint,
                "invalid Parcela trust receipt"
            );
        }
        let trusted = trusted_pair(&request.anchor()?)?;
        Ok(State { managed, trusted })
    }

    pub(super) fn apply(self, request: &TrustAdmin) -> Result<Value> {
        ensure!(identity() == (0, 0), "administrator approval required");
        admin_directory(config()?)?;
        // Also held by the installer. The selected current root cannot be
        // archived and replaced under an outstanding trust transaction.
        let _lock = Lock::exclusive(File::open(config()?)?)
            .context("another installation or trust update is active")?;
        let before = self.inspect(request)?;
        if before.satisfied(request.action) {
            return Ok(self.report(request, before, false));
        }
        let fingerprint = &request.fingerprint;
        let path = marker(fingerprint)?;
        match request.action {
            Action::Install => {
                ensure!(
                    !installed(fingerprint)?,
                    "System keychain already contains this certificate, inspect its ownership"
                );
                if before.managed {
                    // The prior certificate and trust rule are both gone.
                    Anchor::remove_matching(&path, fingerprint)?;
                }
                let anchor = request.anchor()?;
                let status = security()?
                    .args([
                        "add-trusted-cert",
                        "-d",
                        "-r",
                        "trustRoot",
                        "-p",
                        "ssl",
                        "-k",
                        KEYCHAIN,
                    ])
                    .arg(ANCHOR)
                    .status()?;
                confirm_import(&anchor, &path, status.success(), trusted_pair)?;
                admin_file(&path)?;
            }
            Action::Remove => {
                ensure!(
                    before.managed,
                    "administrator trust is not managed by Parcela"
                );
                if before.trusted {
                    let status = security()?
                        .args(["remove-trusted-cert", "-d"])
                        .arg(&path)
                        .status()?;
                    ensure!(
                        status.success() && !self.contains(fingerprint)?,
                        "could not retire administrator TLS trust"
                    );
                }
                if installed(fingerprint)? {
                    let status = security()?
                        .args(["delete-certificate", "-Z", fingerprint, KEYCHAIN])
                        .status()?;
                    ensure!(
                        status.success() && !installed(fingerprint)?,
                        "could not remove the exact Parcela certificate"
                    );
                }
                Anchor::remove_matching(&path, fingerprint)?;
            }
        }
        let after = self.inspect(request)?;
        ensure!(
            after.satisfied(request.action),
            "System trust verification failed, inspect before retrying"
        );
        Ok(self.report(request, after, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;

    fn fixture() -> Result<(tempfile::TempDir, Anchor)> {
        let root = tempfile::tempdir_in(env::temp_dir().canonicalize()?)?;
        let private = root.path().join("maintenance");
        let signer = root.path().join("signer");
        for path in [&private, &signer] {
            fs::DirBuilder::new().mode(0o700).create(path)?;
        }
        // On macOS a directory under /private/tmp can inherit the wheel group.
        // The private issuer fixture runs as the current user and group.
        // SAFETY: getegid takes no arguments and cannot fail.
        let gid = unsafe { libc::getegid() };
        let anchor = crate::ingress::issuer::provision(&private, &signer, gid)?;
        Ok((root, anchor))
    }

    #[test]
    fn an_unconfirmed_import_cannot_authorize_deletion() -> Result<()> {
        let (root, anchor) = fixture()?;
        let path = root.path().join("maintenance/receipt.crt");
        for (success, verified) in [(false, false), (false, true), (true, false)] {
            assert!(confirm_import(&anchor, &path, success, |_| Ok(verified)).is_err());
            assert!(!path.try_exists()?);
        }
        confirm_import(&anchor, &path, true, |_| Ok(true))?;
        assert_eq!(
            Anchor::read(&path, identity().0)?.fingerprint(),
            anchor.fingerprint()
        );
        Ok(())
    }

    #[test]
    fn fresh_root_is_absent_in_both_administrator_stores() -> Result<()> {
        let (_root, anchor) = fixture()?;
        assert!(!tls_setting(&anchor)?);
        assert!(!installed(&anchor.fingerprint())?);
        assert!(!trusted_pair(&anchor)?);
        validate_sudo()?;
        Ok(())
    }
}
