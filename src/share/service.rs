//! Operators own Service advertisements, DNS and certificates. This account
//! can only publish HTTPS routes on the loopback port in its pinned binding.
use anyhow::{Context, Result, ensure};
use rustls::{
    RootCertStore,
    pki_types::{CertificateDer, PrivateKeyDer, UnixTime, pem::PemObject},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub version: u8,
    pub uid: u32,
    pub service: String,
    pub domain: String,
    pub tls_port: u16,
    pub certificate: PathBuf,
    pub private_key: PathBuf,
}

fn operator_file(path: &Path, key: bool) -> Result<Vec<u8>> {
    ensure!(
        path.is_absolute() && !path.components().any(|c| matches!(c, Component::ParentDir)),
        "expected absolute operator path"
    );
    for parent in path.ancestors().skip(1) {
        let m = fs::symlink_metadata(parent)?;
        ensure!(
            m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0,
            "operator directory must be root-owned and protected: {}",
            parent.display()
        );
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = file.metadata()?;
    ensure!(
        m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0,
        "expected protected root-owned operator file"
    );
    if key {
        // SAFETY: getegid has no arguments and always succeeds.
        ensure!(
            m.mode() & 0o007 == 0
                && (m.mode() & 0o070 == 0 || m.gid() == unsafe { libc::getegid() }),
            "private key must be restricted to this account's private group"
        );
    }
    let mut bytes = Vec::new();
    file.take(131073).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 131072, "operator file too large");
    Ok(bytes)
}

impl Binding {
    pub fn read(path: &Path) -> Result<Self> {
        let b: Self = serde_json::from_slice(
            &operator_file(path, false).context("read sharing.service operator binding")?,
        )?;
        // SAFETY: geteuid has no arguments and always succeeds.
        b.check(unsafe { libc::geteuid() })?;
        Ok(b)
    }

    fn check(&self, uid: u32) -> Result<()> {
        ensure!(
            self.version == 1 && self.uid == uid,
            "unsupported or wrong-account Service binding"
        );
        let name = self
            .service
            .strip_prefix("svc:")
            .context("expected svc: name")?;
        ensure!(
            !name.is_empty()
                && name.len() <= 63
                && !name.starts_with('-')
                && !name.ends_with('-')
                && name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'),
            "invalid Tailscale Service name"
        );
        ensure!(
            self.tls_port >= 1024 && super::domain_name(&self.domain)? == self.domain,
            "invalid Service port or suffix"
        );
        ensure!(
            self.certificate.is_absolute()
                && self.private_key.is_absolute()
                && self.private_key != self.certificate,
            "use separate absolute paths for the certificate and key"
        );
        Ok(())
    }

    /// The tag also forces Caddy to reload a renewed certificate at unchanged paths.
    pub(crate) fn certificate_tag(&self) -> Result<String> {
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let chain = operator_file(&self.certificate, false)?;
        let key = operator_file(&self.private_key, true)?;
        verify(&chain, &key, &self.domain, &roots)
    }
}

pub(crate) fn verify(
    chain: &[u8],
    key: &[u8],
    domain: &str,
    roots: &RootCertStore,
) -> Result<String> {
    let certificates =
        CertificateDer::pem_slice_iter(chain).collect::<std::result::Result<Vec<_>, _>>()?;
    let leaf = certificates.first().context("empty Service certificate")?;
    let wildcard = format!("*.{domain}");
    let parsed = webpki::EndEntityCert::try_from(leaf)?;
    ensure!(
        parsed.valid_dns_names().eq([wildcard.as_str()]),
        "Service certificate must be scoped to {wildcard}"
    );
    // Only certificate signatures and key matching are used here, never key exchange.
    #[allow(deprecated)]
    let crypto = rustls::crypto::ring::default_provider();
    rustls::client::verify_server_cert_signed_by_trust_anchor(
        &rustls::server::ParsedCertificate::try_from(leaf)?,
        roots,
        &certificates[1..],
        UnixTime::now(),
        crypto.signature_verification_algorithms.all,
    )?;
    let key = PrivateKeyDer::from_pem_slice(key)?;
    let pair = rustls::sign::CertifiedKey::from_der(certificates, key, &crypto)?;
    pair.keys_match()?;
    Ok(fingerprint(&pair.cert))
}

// Keep the complete ordered chain in the identity. Intermediates can
// rotate without changing the key or the leaf certificate. DER is length
// delimited, so changes to PEM wrapping do not trigger reloads.
pub(crate) fn fingerprint(chain: &[CertificateDer<'_>]) -> String {
    let mut hash = Sha256::new();
    for certificate in chain {
        hash.update(certificate.as_ref());
    }
    format!(
        "service-{}",
        hash.finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binding_changes_withdraw_old_claims_without_a_bridge_fallback() {
        use crate::share::{Domain, DomainPolicy};
        let binding = Binding {
            version: 1,
            uid: 1111,
            service: "svc:alice".into(),
            domain: "alice.example.org".into(),
            tls_port: 24443,
            certificate: "/etc/cert.pem".into(),
            private_key: "/etc/key.pem".into(),
        };
        let path = PathBuf::from("/etc/parcela/services/alice.json");
        let mut route = Domain {
            name: binding.domain.clone(),
            port: binding.tls_port,
            service: Some(binding.clone()),
            binding_path: Some(path.clone()),
            prefix: None,
            paired: false,
        };
        let enrolled = DomainPolicy(Some((path.clone(), binding)));
        let bridge = DomainPolicy(None);
        assert!(enrolled.allows(&route));
        assert!(!bridge.allows(&route));
        route.service.as_mut().unwrap().service = "svc:bob".into();
        assert!(!enrolled.allows(&route));
        route.service = None;
        assert!(!bridge.allows(&route));
        route.binding_path = None;
        assert!(bridge.allows(&route));
        assert!(!enrolled.allows(&route));
        let settings = crate::state::host::Sharing {
            service: Some("/tmp/missing-binding.json".into()),
            ..Default::default()
        };
        assert!(!route.matches_policy(&settings));
        route.prefix = Some("alice".into());
        assert!(!bridge.allows(&route));
    }

    #[test]
    fn operator_policy_is_account_specific() {
        let mut b = Binding {
            version: 1,
            uid: 1111,
            service: "svc:parcela-alice".into(),
            domain: "alice.example.org".into(),
            tls_port: 24443,
            certificate: "/etc/cert.pem".into(),
            private_key: "/etc/key.pem".into(),
        };
        b.check(1111).unwrap();
        assert!(b.check(1112).is_err());
        b.tls_port = 443;
        assert!(b.check(1111).is_err());
        b.tls_port = 24443;
        b.service = "svc:unsafe/path".into();
        assert!(b.check(1111).is_err());
        assert!(operator_file(Path::new("/tmp/missing.key"), true).is_err());
    }
}
