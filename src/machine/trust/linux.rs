//! Linux anchor directories and extracted TLS bundles.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Store {
    pub(super) label: &'static str,
    pub(super) sources: &'static str,
    pub(super) bundle: &'static str,
    pub(super) update: &'static str,
    pub(super) args: &'static [&'static str],
}

const STORES: [Store; 3] = [
    Store {
        label: "Arch Linux system trust",
        sources: "/etc/ca-certificates/trust-source/anchors",
        bundle: "/etc/ca-certificates/extracted/tls-ca-bundle.pem",
        update: "/usr/bin/update-ca-trust",
        args: &["extract"],
    },
    Store {
        label: "Red Hat system trust",
        sources: "/etc/pki/ca-trust/source/anchors",
        bundle: "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
        update: "/usr/bin/update-ca-trust",
        args: &["extract"],
    },
    Store {
        label: "Debian system trust",
        sources: "/usr/local/share/ca-certificates",
        bundle: "/etc/ssl/certs/ca-certificates.crt",
        update: "/usr/sbin/update-ca-certificates",
        args: &[],
    },
];

impl Store {
    pub(super) fn system() -> Result<Self> {
        ensure!(
            cfg!(target_os = "linux"),
            "system trust is unavailable on this platform"
        );
        let mut selected = None;
        for store in STORES {
            if exists(Path::new(store.update))? && exists(Path::new(store.sources))? {
                ensure!(selected.is_none(), "ambiguous system CA store");
                selected = Some(store);
            }
        }
        let store = selected.context("no supported system CA store, use parcela trust --export")?;
        admin_directory(Path::new(store.sources))?;
        protected_executable(Path::new(store.update))?;
        Ok(store)
    }

    pub(super) fn source(self, digest: &str) -> PathBuf {
        Path::new(self.sources).join(format!("parcela-{digest}.crt"))
    }

    pub(super) fn inspect(self, request: &TrustAdmin) -> Result<State> {
        let path = self.source(&request.fingerprint);
        let managed = exists(&path)?;
        if managed {
            ensure!(
                Anchor::read(&path, 0)?.fingerprint() == request.fingerprint,
                "the trust source contains a different certificate"
            );
        }
        Ok(State {
            managed,
            trusted: self.contains(&request.fingerprint)?,
        })
    }

    pub(super) fn contains(self, digest: &str) -> Result<bool> {
        let mut bytes = Vec::new();
        admin_file(Path::new(self.bundle))?
            .take(MAX_BUNDLE + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_BUNDLE,
            "system certificate bundle is too large"
        );
        let certs = pem::parse_many(bytes)?;
        ensure!(
            !certs.is_empty() && certs.iter().all(|cert| cert.tag() == "CERTIFICATE"),
            "unrecognized system CA bundle"
        );
        Ok(certs
            .iter()
            .any(|cert| crate::machine::policy::digest(cert.contents()) == digest))
    }

    pub(super) fn apply(self, request: &TrustAdmin) -> Result<Value> {
        ensure!(identity() == (0, 0), "administrator approval required");
        let dir = Path::new(self.sources);
        admin_directory(dir)?;
        let _lock = crate::state::private::Lock::exclusive(File::open(dir)?)
            .context("another trust update is active")?;
        let anchor = request.anchor()?;
        let before = self.inspect(request)?;
        if before.satisfied(request.action) {
            return Ok(self.report(request, before, false));
        }
        protected_executable(Path::new(self.update))?;
        let path = self.source(&request.fingerprint);
        match request.action {
            Action::Install => anchor.write(&path)?,
            Action::Remove if before.managed => {
                Anchor::remove_matching(&path, &request.fingerprint)?
            }
            Action::Remove => (),
        }
        // Re-running after interruption reconciles the source and extracted
        // bundle. Never erase an external copy, even of the very same root.
        let reconcile = |action| -> Result<State> {
            self.refresh()?;
            let after = self.inspect(request)?;
            ensure!(
                after.satisfied(action),
                "CA store verification failed, inspect other trust sources and retry"
            );
            Ok(after)
        };
        let result = reconcile(request.action);
        if result.is_err() && request.action == Action::Install && !before.managed {
            // Never leave a new source to take effect unexpectedly on the next
            // system refresh. Never undo a removal by restoring trust.
            Anchor::remove_matching(&path, &request.fingerprint)
                .context("CA refresh failed and the new trust source could not be removed")?;
            reconcile(Action::Remove)
                .context("removed the new source, verify the system CA store")?;
        }
        result.map(|after| self.report(request, after, true))
    }

    pub(super) fn refresh(self) -> Result<()> {
        let status = system_command(self.update)
            .args(self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        ensure!(
            status.success(),
            "CA store refresh failed, retry the same trust operation"
        );
        Ok(())
    }
}
