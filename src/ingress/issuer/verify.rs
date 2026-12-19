//! Validation is an edge responsibility. Pin local trust separately from the
//! operator's trust store and validate the entire chain before publication.
use super::{
    Anchor,
    authority::{self, Validity, parse},
    files, local_name,
};
use crate::project::config::dns_label;
use anyhow::{Context, Result, ensure};
use rustls::{
    RootCertStore,
    crypto::CryptoProvider,
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, TrustAnchor, UnixTime},
    sign::CertifiedKey,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use time::OffsetDateTime;
use x509_parser::extensions::GeneralName;

#[derive(PartialEq, Eq)]
pub(super) enum Assignment {
    Local(String),
    Operator {
        zone: String,
        chain: PathBuf,
        key: PathBuf,
        owner_uid: u32,
    },
}

/// Only constructors in this module can produce validated material.
#[derive(Clone)]
pub struct Certificate {
    pub(super) name: String,
    pub(super) key: Arc<CertifiedKey>,
    pub(super) valid: Validity,
    pub(super) checked_at: i64,
    pub(super) assignment: Arc<Assignment>,
    pub(super) root: Arc<TrustAnchor<'static>>,
}

impl Certificate {
    pub fn hostname(&self) -> &str {
        &self.name
    }

    pub fn expires_at(&self) -> i64 {
        self.valid.end
    }

    pub fn key(&self) -> Arc<CertifiedKey> {
        self.key.clone()
    }

    pub(super) fn local(
        name: &str,
        chain: [CertificateDer<'static>; 2],
        key: PrivateKeyDer<'static>,
        anchor: &Anchor,
        provider: &CryptoProvider,
    ) -> Result<Self> {
        local_name(name)?;
        let leaf = parse(&chain[0])?;
        let intermediate = parse(&chain[1])?;
        let san = leaf
            .subject_alternative_name()?
            .context("missing local SAN")?;
        ensure!(
            san.value.general_names.as_slice() == [GeneralName::DNSName(name)],
            "local certificate must cover exactly the requested hostname"
        );
        authority::verify_intermediate(anchor, &intermediate)?;
        authority::verify_leaf(&intermediate, &leaf)?;
        let mut roots = RootCertStore::empty();
        roots.add(anchor.der.clone())?;
        Self::verified(
            name,
            chain.into(),
            key,
            &roots,
            provider,
            Assignment::Local(anchor.fingerprint()),
        )
    }

    fn verified(
        name: &str,
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        roots: &RootCertStore,
        provider: &CryptoProvider,
        assignment: Assignment,
    ) -> Result<Self> {
        let now = UnixTime::now();
        let (leaf, issuers) = chain.split_first().context("empty certificate chain")?;
        let certificate = webpki::EndEntityCert::try_from(leaf)?;
        let path = certificate.verify_for_usage(
            provider.signature_verification_algorithms.all,
            &roots.roots,
            issuers,
            now,
            webpki::KeyUsage::server_auth(),
            None,
            None,
        )?;
        // Do not serve extraneous certificates, partial paths, or certificates
        // in a different order from the one the verifier actually checked.
        ensure!(
            path.intermediate_certificates()
                .map(|cert| cert.der())
                .eq(issuers.iter().cloned()),
            "supply the verified chain in leaf-first order, without a root"
        );
        let root = Arc::new(path.anchor().to_owned());
        certificate.verify_is_valid_for_subject_name(&ServerName::try_from(name)?)?;
        let mut valid = Validity::of(&parse(leaf)?);
        for issuer in issuers {
            let lifetime = Validity::of(&parse(issuer)?);
            valid.start = valid.start.max(lifetime.start);
            valid.end = valid.end.min(lifetime.end);
        }
        let checked_at = OffsetDateTime::now_utc().unix_timestamp();
        ensure!(
            valid.contains(checked_at),
            "chain outside its validity period"
        );
        let key = CertifiedKey::from_der(chain, key, provider)?;
        key.keys_match()?;
        Ok(Self {
            name: name.to_owned(),
            key: Arc::new(key),
            valid,
            checked_at,
            assignment: Arc::new(assignment),
            root,
        })
    }
}

/// An operator assigns either a single DNS name (e.g. the review control
/// site) or a zone one level below which the edge reserves individual names.
/// The caller supplies a trust store independent from the local machine CA.
pub struct Operator<'a> {
    pub zone: &'a str,
    pub chain: &'a Path,
    pub key: &'a Path,
    pub owner_uid: u32,
}

impl Operator<'_> {
    pub(super) fn assignment(&self) -> Assignment {
        Assignment::Operator {
            zone: self.zone.to_owned(),
            chain: self.chain.to_owned(),
            key: self.key.to_owned(),
            owner_uid: self.owner_uid,
        }
    }

    pub fn load(
        &self,
        name: &str,
        roots: &RootCertStore,
        provider: &CryptoProvider,
    ) -> Result<Certificate> {
        ensure!(
            self.zone.contains('.')
                && self.zone.len() <= 253
                && name.len() <= 253
                && self.zone.split('.').all(|label| dns_label(label).is_ok())
                && !self.zone.ends_with(".local")
                && !self.zone.ends_with(".localhost")
                && (name == self.zone || child(name, self.zone)),
            "hostname outside the assigned operator zone"
        );
        let blocks = pem::parse_many(files::read(self.chain, self.owner_uid, false)?)?;
        ensure!(
            (1..=8).contains(&blocks.len())
                && blocks.iter().all(|block| block.tag() == "CERTIFICATE"),
            "invalid operator certificate chain"
        );
        let chain: Vec<CertificateDer<'static>> = blocks
            .into_iter()
            .map(|b| b.into_contents().into())
            .collect();
        let leaf = parse(&chain[0])?;
        let san = leaf
            .subject_alternative_name()?
            .context("missing operator SAN")?;
        for item in &san.value.general_names {
            let GeneralName::DNSName(dns) = item else {
                anyhow::bail!("operator certificates require DNS SANs");
            };
            let dns = dns.to_ascii_lowercase();
            ensure!(
                dns == self.zone
                    || (name != self.zone
                        && dns.len() <= 253
                        && (child(&dns, self.zone) || dns.strip_prefix("*.") == Some(self.zone))),
                "operator SAN exceeds its assignment"
            );
        }
        let mut keys = pem::parse_many(files::read(self.key, self.owner_uid, true)?)
            .map_err(|_| anyhow::anyhow!("invalid operator private key"))?;
        ensure!(
            keys.len() == 1
                && matches!(
                    keys[0].tag(),
                    "PRIVATE KEY" | "EC PRIVATE KEY" | "RSA PRIVATE KEY"
                ),
            "expected one unencrypted TLS key"
        );
        let key =
            PrivateKeyDer::try_from(keys.remove(0).into_contents()).map_err(anyhow::Error::msg)?;
        Certificate::verified(name, chain, key, roots, provider, self.assignment())
    }
}

fn child(name: &str, zone: &str) -> bool {
    name.split_once('.')
        .is_some_and(|(label, parent)| dns_label(label).is_ok() && parent == zone)
}
