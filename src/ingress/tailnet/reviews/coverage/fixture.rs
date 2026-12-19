//! Disposable operator files for in-process TLS tests only.
use super::*;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use std::{
    fs,
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
};
use tempfile::TempDir;

pub(crate) struct TestOperator {
    dir: TempDir,
    ca: Issuer<'static, KeyPair>,
    pub(crate) roots: RootCertStore,
    pub(crate) pem: String,
    pub(crate) control: Operator,
    pub(crate) previews: Operator,
}

impl Coverage {
    // End just the allocated wildcard lease. Keep the control origin and
    // reviewer live to exercise a lost reservation during the first check.
    pub(crate) fn withdraw_test_preview(&self) -> Result<()> {
        let preview = self
            .0
            .reviews
            .0
            .coverage
            .get()
            .context("no coverage")?
            .lock()
            .expect("test coverage")
            .values()
            .filter_map(Weak::upgrade)
            .find(|b| b.preview.is_some())
            .context("no preview lease")?;
        CoverageLease(preview).close();
        Ok(())
    }
}

impl TestOperator {
    pub(crate) fn new(control: &str, zone: &str) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let owner_uid = fs::metadata(&base)?.uid();
        let mut ca = CertificateParams::default();
        ca.distinguished_name
            .push(DnType::CommonName, "Isolated review fixture");
        ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        ca.key_usages.push(KeyUsagePurpose::KeyCertSign);
        let key = KeyPair::generate()?;
        let mut roots = RootCertStore::empty();
        let anchor = ca.self_signed(&key)?;
        roots.add(anchor.der().clone())?;
        let files = |scope, label: &str| Operator {
            scope,
            chain: base.join(format!("{label}.pem")),
            key: base.join(format!("{label}.key")),
            owner_uid,
        };
        let operator = Self {
            dir,
            ca: Issuer::new(ca, key),
            roots,
            pem: anchor.pem(),
            control: files(Scope::Exact(control.into()), "control"),
            previews: files(Scope::Children(zone.into()), "previews"),
        };
        operator.write(&operator.control, &[control], None)?;
        operator.write(&operator.previews, &[&format!("*.{zone}")], None)?;
        Ok(operator)
    }

    pub(crate) fn coverage(&self, site: &Reviews, certs: Arc<Certificates>) -> Result<Coverage> {
        site.coverage(
            certs,
            self.control.clone(),
            Some(self.previews.clone()),
            self.roots.clone(),
        )
    }

    pub(crate) fn exact(&self, host: &str) -> Result<Operator> {
        let base = self.dir.path().canonicalize()?;
        let label = Uuid::new_v4();
        let files = Operator {
            scope: Scope::Exact(host.into()),
            chain: base.join(format!("{label}.pem")),
            key: base.join(format!("{label}.key")),
            owner_uid: self.control.owner_uid,
        };
        self.write(&files, &[host], None)?;
        Ok(files)
    }

    pub(super) fn write(
        &self,
        files: &Operator,
        names: &[&str],
        valid: Option<Duration>,
    ) -> Result<()> {
        let mut params =
            CertificateParams::new(names.iter().map(|s| s.to_string()).collect::<Vec<_>>())?;
        if let Some(valid) = valid {
            params.not_after = time::OffsetDateTime::now_utc() + valid;
        }
        let key = KeyPair::generate()?;
        let leaf = params.signed_by(&key, &self.ca)?;
        fs::write(&files.chain, leaf.pem())?;
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&files.key)?
            .write_all(key.serialize_pem().as_bytes())?;
        Ok(())
    }
}
