//! Validation is an edge responsibility. Pin local trust separately from the
//! operator's trust store and validate the entire chain before publication.
use super::{
    Anchor,
    authority::{self, Validity, parse},
    files,
    files::Access,
    local_name,
};
use crate::project::config::dns_label;
use anyhow::{Context, Result, ensure};
use rustls::{
    RootCertStore,
    crypto::CryptoProvider,
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, TrustAnchor, UnixTime},
    sign::CertifiedKey,
};
use std::{path::PathBuf, sync::Arc};
use time::OffsetDateTime;
use uuid::Uuid;
use x509_parser::extensions::GeneralName;

#[derive(PartialEq, Eq)]
pub(super) enum Assignment {
    Local(String),
    Operator(Operator),
    #[cfg(feature = "private-ingress")]
    Embedded,
}

/// Only constructors in this module can produce validated material.
#[derive(Clone)]
pub struct Certificate {
    pub(super) name: String,
    pub(super) binding: Uuid,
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
        binding: Uuid,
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
            binding,
            chain.into(),
            key,
            &roots,
            provider,
            Assignment::Local(anchor.fingerprint()),
        )
    }

    fn verified(
        name: &str,
        binding: Uuid,
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
        roots: &RootCertStore,
        provider: &CryptoProvider,
        assignment: Assignment,
    ) -> Result<Self> {
        ensure!(!binding.is_nil(), "missing certificate binding identity");
        let now = UnixTime::now();
        let (leaf, issuers) = chain.split_first().context("empty certificate chain")?;
        let certificate = webpki::EndEntityCert::try_from(leaf)?;
        // A cross-signed CA may also be trusted directly. Require the supplied
        // path during path building so webpki keeps looking after a shortcut.
        let exact_chain = |path: &webpki::VerifiedPath<'_>| {
            if !path
                .intermediate_certificates()
                .map(|cert| cert.der())
                .eq(issuers.iter().cloned())
            {
                return Err(webpki::Error::UnknownIssuer);
            }
            // A supplied copy of the final trust anchor is never an issuer.
            if let Some(last) = issuers.last() {
                let tail = webpki::anchor_from_trusted_cert(last)?;
                if tail.subject == path.anchor().subject
                    && tail.subject_public_key_info == path.anchor().subject_public_key_info
                {
                    return Err(webpki::Error::UnknownIssuer);
                }
            }
            Ok(())
        };
        let path = certificate
            .verify_for_usage(
                provider.signature_verification_algorithms.all,
                &roots.roots,
                issuers,
                now,
                webpki::KeyUsage::server_auth(),
                None,
                Some(&exact_chain),
            )
            .context("supply a valid chain in leaf-first order, without the trust anchor")?;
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
            binding,
            key: Arc::new(key),
            valid,
            checked_at,
            assignment: Arc::new(assignment),
            root,
        })
    }
}

/// A control origin is exact. Only a separately delegated zone can serve
/// child labels or accept a wildcard certificate.
#[derive(Clone, PartialEq, Eq)]
pub enum Scope {
    Exact(String),
    Children(String),
}

impl Scope {
    fn permits(&self, name: &str) -> bool {
        match self {
            Self::Exact(host) => name == host && external_name(host),
            Self::Children(zone) => child(name, zone) && external_name(zone),
        }
    }

    fn permits_san(&self, dns: &str) -> bool {
        dns.len() <= 253
            && (self.permits(dns)
                || matches!(self, Self::Children(zone) if dns.strip_prefix("*.") == Some(zone)))
    }
}

pub(in crate::ingress) fn external_name(name: &str) -> bool {
    name.len() <= 253
        && name.contains('.')
        && name.split('.').all(|label| dns_label(label).is_ok())
        && rustls::pki_types::DnsName::try_from(name).is_ok()
        && !name.ends_with(".local")
        && !name.ends_with(".localhost")
}

/// The caller supplies a trust store independent from the local machine CA.
#[derive(Clone, PartialEq, Eq)]
pub struct Operator {
    pub scope: Scope,
    pub chain: PathBuf,
    pub key: PathBuf,
    pub owner_uid: u32,
}

impl Operator {
    pub fn load(
        &self,
        name: &str,
        binding: Uuid,
        roots: &RootCertStore,
        provider: &CryptoProvider,
    ) -> Result<Certificate> {
        ensure!(
            external_name(name) && self.scope.permits(name),
            "hostname outside the assigned operator scope"
        );
        let chain = files::read(&self.chain, Access::Public(self.owner_uid))?;
        let key = files::read(&self.key, Access::Private(self.owner_uid))?;
        let (chain, key) = self.scope.decode(&chain, &key)?;
        Certificate::verified(
            name,
            binding,
            chain,
            key,
            roots,
            provider,
            Assignment::Operator(self.clone()),
        )
    }
}

impl Scope {
    fn decode(
        &self,
        pem_chain: &[u8],
        pem_key: &[u8],
    ) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
        let blocks = pem::parse_many(pem_chain)?;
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
        ensure!(!leaf.is_ca(), "a CA cannot be an edge leaf");
        if let Self::Exact(host) = self {
            ensure!(
                san.value.general_names.as_slice() == [GeneralName::DNSName(host)],
                "expected exactly the requested DNS name"
            );
        }
        for item in &san.value.general_names {
            let GeneralName::DNSName(dns) = item else {
                anyhow::bail!("operator certificates require DNS SANs");
            };
            ensure!(
                self.permits_san(&dns.to_ascii_lowercase()),
                "operator SAN exceeds its assignment"
            );
        }
        let mut keys = pem::parse_many(pem_key)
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
        Ok((chain, key))
    }
}

#[cfg(feature = "private-ingress")]
impl Certificate {
    pub(super) fn embedded(
        name: &str,
        binding: Uuid,
        chain: &[u8],
        key: &[u8],
        roots: &RootCertStore,
        provider: &CryptoProvider,
    ) -> Result<Self> {
        ensure!(
            external_name(name) && name.ends_with(".ts.net") && name.split('.').count() == 4,
            "invalid embedded name"
        );
        let (chain, key) = Scope::Exact(name.into()).decode(chain, key)?;
        Self::verified(
            name,
            binding,
            chain,
            key,
            roots,
            provider,
            Assignment::Embedded,
        )
    }
}

fn child(name: &str, zone: &str) -> bool {
    name.split_once('.')
        .is_some_and(|(label, parent)| dns_label(label).is_ok() && parent == zone)
}
