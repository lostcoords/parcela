//! Offline root maintenance and an online intermediate restricted to local TLS.
use super::{files, files::Access, local_name};
use anyhow::{Context, Result, ensure};
use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    NameConstraints, PublicKeyData, SubjectPublicKeyInfo,
};
use rustls::pki_types::CertificateDer;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    os::unix::fs::MetadataExt,
    path::Path,
};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;
use x509_parser::{extensions::GeneralName, prelude::X509Certificate};

const ROOT: &str = "root.pem";
const ISSUER: &str = "issuer.pem";
const ROOT_DAYS: i64 = 3650;
const ISSUER_DAYS: i64 = 180;
const LEAF_SECONDS: i64 = 24 * 60 * 60;

pub(super) fn parse(der: &[u8]) -> Result<X509Certificate<'_>> {
    let (tail, cert) = x509_parser::parse_x509_certificate(der)
        .map_err(|_| anyhow::anyhow!("invalid X.509 certificate"))?;
    ensure!(tail.is_empty(), "trailing certificate data");
    Ok(cert)
}

#[derive(Clone, Copy)]
pub(super) struct Validity {
    pub start: i64,
    pub end: i64,
}

impl Validity {
    pub fn of(cert: &X509Certificate<'_>) -> Self {
        Self {
            start: cert.validity().not_before.timestamp(),
            end: cert.validity().not_after.timestamp(),
        }
    }

    pub fn contains(self, time: i64) -> bool {
        self.start <= time && time < self.end
    }

    fn covers(self, child: Self) -> bool {
        self.start <= child.start && child.start < child.end && child.end <= self.end
    }

    fn limit(
        self,
        params: &mut CertificateParams,
        now: OffsetDateTime,
        lifetime: Duration,
    ) -> Result<()> {
        ensure!(
            self.contains(now.unix_timestamp()),
            "issuer outside its validity period"
        );
        params.not_before =
            (now - Duration::minutes(5)).max(OffsetDateTime::from_unix_timestamp(self.start)?);
        params.not_after =
            (params.not_before + lifetime).min(OffsetDateTime::from_unix_timestamp(self.end)?);
        Ok(())
    }
}

/// A public, installation-specific trust anchor. Only the administrator can
/// access its private key. Inspection still works after the root expires.
#[derive(Clone)]
pub struct Anchor {
    pub(super) der: CertificateDer<'static>,
    pub(super) valid: Validity,
}

impl Anchor {
    fn from_der(der: CertificateDer<'static>) -> Result<Self> {
        let cert = parse(&der)?;
        check_ca(&cert, 1)?;
        ensure!(
            cert.issuer() == cert.subject(),
            "expected a self-issued root"
        );
        cert.verify_signature(None)?;
        let valid = Validity::of(&cert);
        Ok(Self { der, valid })
    }

    pub fn fingerprint(&self) -> String {
        Sha256::digest(&self.der)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    pub fn pem(&self) -> String {
        pem::encode(&pem::Pem::new("CERTIFICATE", self.der.to_vec()))
    }

    pub(crate) fn certificate(&self) -> CertificateDer<'static> {
        self.der.clone()
    }

    pub(crate) fn valid_at(&self, time: i64) -> bool {
        self.valid.contains(time)
    }

    /// Unix seconds, for diagnostics and advance notice of manual retirement.
    pub fn expires_at(&self) -> i64 {
        self.valid.end
    }

    pub fn read(path: &Path, owner_uid: u32) -> Result<Self> {
        let bytes = files::read(path, Access::Public(owner_uid))?;
        let der = pem::parse(bytes.as_slice()).context("invalid public root PEM")?;
        let anchor = Self::from_der(der.into_contents().into())?;
        // Require exactly our exported PEM. In particular, a second trust
        // anchor or key must never ride along to a system trust utility.
        ensure!(
            anchor.pem().as_bytes() == bytes,
            "unexpected public root contents"
        );
        Ok(anchor)
    }

    /// A repeat export must identify exactly the same installation.
    pub fn write(&self, path: &Path) -> Result<()> {
        if files::exists(path)? {
            let previous = Self::read(path, files::uid())?;
            ensure!(
                previous.der == self.der,
                "a different trust anchor already exists"
            );
            return Ok(());
        }
        files::write(
            path,
            self.pem().as_bytes(),
            Access::Public(files::uid()),
            false,
        )
    }

    /// Used only after separate operator approval. This removes one owned
    /// public export. OS trust-store reconciliation is platform-specific.
    pub fn remove_matching(path: &Path, fingerprint: &str) -> Result<()> {
        let anchor = Self::read(path, files::uid())?;
        ensure!(
            anchor.fingerprint() == fingerprint,
            "trust anchor fingerprint mismatch"
        );
        fs::remove_file(path)?;
        File::open(path.parent().context("missing anchor directory")?)?.sync_all()?;
        Ok(())
    }
}

fn ca_params(depth: u8, role: &str) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name.push(
        DnType::CommonName,
        format!("Parcela {role} {}", Uuid::new_v4()),
    );
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(depth));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.use_authority_key_identifier_extension = depth == 0;
    // A permitted DNS subtree alone does not constrain IP SANs. Reject both
    // address families, even when a client accepts IP addresses for TLS.
    params.name_constraints = Some(NameConstraints {
        permitted_subtrees: vec![
            GeneralSubtree::DnsName("localhost".into()),
            GeneralSubtree::DnsName("local".into()),
        ],
        excluded_subtrees: vec![
            GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix([0; 4], 0)),
            GeneralSubtree::IpAddress(CidrSubnet::from_v6_prefix([0; 16], 0)),
        ],
    });
    params
}

fn check_ca(cert: &X509Certificate<'_>, depth: u32) -> Result<()> {
    let basic = cert
        .basic_constraints()?
        .context("missing basic constraints")?;
    let usage = cert.key_usage()?.context("missing signing key usage")?;
    let extended = cert
        .extended_key_usage()?
        .context("missing signing purpose")?
        .value;
    ensure!(
        basic.critical
            && basic.value.ca
            && basic.value.path_len_constraint == Some(depth)
            && usage.critical
            && usage.value.key_cert_sign()
            && extended.server_auth
            && !extended.any
            && !extended.client_auth
            && !extended.code_signing
            && !extended.email_protection
            && !extended.time_stamping
            && !extended.ocsp_signing
            && extended.other.is_empty(),
        "unexpected local CA profile"
    );
    let limits = cert
        .name_constraints()?
        .context("missing local CA name constraints")?;
    let allowed = limits
        .value
        .permitted_subtrees
        .as_deref()
        .unwrap_or_default();
    let denied = limits
        .value
        .excluded_subtrees
        .as_deref()
        .unwrap_or_default();
    ensure!(
        limits.critical
            && allowed.len() == 2
            && denied.len() == 2
            && allowed[0].base == GeneralName::DNSName("localhost")
            && allowed[1].base == GeneralName::DNSName("local")
            && denied[0].base == GeneralName::IPAddress(&[0; 8])
            && denied[1].base == GeneralName::IPAddress(&[0; 32]),
        "unexpected local CA name constraints"
    );
    Ok(())
}

/// One signing key, its certificate and, for the online signer, a copy of
/// the public root. The edge pins its own copy independently.
struct Material {
    issuer: Issuer<'static, KeyPair>,
    cert: CertificateDer<'static>,
    anchor: Anchor,
    valid: Validity,
}

impl Material {
    fn load(path: &Path, access: Access, root: bool) -> Result<Self> {
        let bytes = files::read(path, access)?;
        let parts = pem::parse_many(bytes).map_err(|_| anyhow::anyhow!("invalid CA bundle"))?;
        ensure!(
            parts.len() == if root { 2 } else { 3 }
                && parts[0].tag() == "PRIVATE KEY"
                && parts[1..].iter().all(|p| p.tag() == "CERTIFICATE"),
            "unexpected CA bundle contents"
        );
        let key = KeyPair::try_from(parts[0].contents())?;
        let cert = CertificateDer::from(parts[1].contents().to_vec());
        let parsed = parse(&cert)?;
        ensure!(
            key.subject_public_key_info() == parsed.public_key().raw,
            "CA key mismatch"
        );
        let valid = Validity::of(&parsed);
        let anchor = if root {
            Anchor::from_der(cert.clone())?
        } else {
            let anchor = Anchor::from_der(parts[2].contents().to_vec().into())?;
            verify_intermediate(&anchor, &parsed)?;
            anchor
        };
        let issuer = Issuer::from_ca_cert_der(&cert, key)?;
        Ok(Self {
            issuer,
            cert,
            anchor,
            valid,
        })
    }
}

pub(super) fn verify_intermediate(anchor: &Anchor, cert: &X509Certificate<'_>) -> Result<()> {
    check_ca(cert, 0)?;
    let root = parse(&anchor.der)?;
    ensure!(
        cert.issuer() == root.subject() && anchor.valid.covers(Validity::of(cert)),
        "invalid local intermediate"
    );
    cert.verify_signature(Some(root.public_key()))?;
    Ok(())
}

pub(super) fn verify_leaf(
    intermediate: &X509Certificate<'_>,
    leaf: &X509Certificate<'_>,
) -> Result<()> {
    let valid = Validity::of(leaf);
    ensure!(
        Validity::of(intermediate).covers(valid) && valid.end - valid.start <= LEAF_SECONDS,
        "invalid local leaf lifetime"
    );
    Ok(())
}

/// Authenticate the existing key pair and its chain without taking a
/// write lock or creating material. The installer needs the expiry before
/// it records a transaction that could otherwise strand a rotation.
pub(crate) fn inspect_intermediate(
    maintenance: &Path,
    signer: &Path,
    signer_gid: u32,
    expected_root: &str,
    now: i64,
) -> Result<i64> {
    let access = files::signer_access(signer, signer_gid)?;
    let root = Material::load(&maintenance.join(ROOT), Access::Private(files::uid()), true)?;
    ensure!(
        root.valid.contains(now)
            && (expected_root.is_empty() || root.anchor.fingerprint() == expected_root),
        "installation root changed or outside its validity period"
    );
    let issuer = Material::load(&signer.join(ISSUER), access, false)?;
    ensure!(
        issuer.anchor.der == root.cert,
        "intermediate belongs to a different installation"
    );
    ensure!(
        issuer.valid.start <= now,
        "intermediate not yet valid, check the clock"
    );
    Ok(issuer.valid.end)
}

/// Provision once and reconcile on subsequent invocations. Both directories
/// must be protected and pre-created by the installer. Only the public root
/// should be copied into the edge or CLI configuration. The installer must
/// reserve a dedicated signer-only primary group before provisioning.
pub fn provision(maintenance: &Path, signer: &Path, signer_gid: u32) -> Result<Anchor> {
    maintain(maintenance, signer, signer_gid, false)
}

/// Replace the intermediate in one atomic write without changing trust.
/// Restart the signer and renew cached leaves after rotation.
pub fn rotate_intermediate(maintenance: &Path, signer: &Path, signer_gid: u32) -> Result<Anchor> {
    maintain(maintenance, signer, signer_gid, true)
}

fn maintain(maintenance: &Path, signer: &Path, signer_gid: u32, rotate: bool) -> Result<Anchor> {
    files::directory(maintenance)?;
    let signing_access = files::signer_access(signer, signer_gid)?;
    let private = maintenance.metadata()?;
    ensure!(
        private.uid() == files::uid()
            && private.mode() & 0o077 == 0
            && maintenance.canonicalize()? != signer.canonicalize()?,
        "root maintenance needs its own private directory"
    );
    // Serialize administration and avoid a writable lock file in the
    // signer's directory. The descriptor is released on crash.
    let _lock = crate::state::private::Lock::exclusive(File::open(maintenance)?)?;
    let root_path = maintenance.join(ROOT);
    let intermediate_path = signer.join(ISSUER);
    let existing = files::exists(&intermediate_path)?;
    let now = OffsetDateTime::now_utc();
    if !files::exists(&root_path)? {
        ensure!(
            !existing && !rotate,
            "root missing, inspect installation before recovery"
        );
        let mut params = ca_params(1, "root");
        params.not_before = now - Duration::minutes(5);
        params.not_after = now + Duration::days(ROOT_DAYS);
        let key = KeyPair::generate()?;
        let cert = params.self_signed(&key)?;
        let bundle = key.serialize_pem() + &cert.pem();
        files::write(
            &root_path,
            bundle.as_bytes(),
            Access::Private(files::uid()),
            false,
        )?;
    }
    let root = Material::load(&root_path, Access::Private(files::uid()), true)?;
    ensure!(
        root.valid.contains(now.unix_timestamp()),
        "root outside its validity period"
    );
    if existing {
        let previous = Material::load(&intermediate_path, signing_access, false)?;
        ensure!(
            previous.anchor.der == root.cert,
            "intermediate belongs to a different installation"
        );
        if !rotate {
            ensure!(
                previous.valid.contains(now.unix_timestamp()),
                "rotate the expired intermediate"
            );
            return Ok(root.anchor);
        }
    }
    let mut params = ca_params(0, "issuer");
    root.valid
        .limit(&mut params, now, Duration::days(ISSUER_DAYS))?;
    let key = KeyPair::generate()?;
    let cert = params.signed_by(&key, &root.issuer)?;
    let bundle = key.serialize_pem() + &cert.pem() + &root.anchor.pem();
    files::write(
        &intermediate_path,
        bundle.as_bytes(),
        signing_access,
        existing,
    )?;
    Ok(root.anchor)
}

/// The only long-lived process that loads the intermediate key. It never
/// opens the root key and accepts no caller-specified X.509 extensions.
pub struct Signer {
    material: Material,
    machine: bool,
}

impl Signer {
    pub fn open(signer: &Path) -> Result<Self> {
        ensure!(files::uid() != 0, "the signer cannot run as administrator");
        let access = files::signer_access(signer, files::gid())?;
        let material = Material::load(&signer.join(ISSUER), access, false)?;
        ensure!(
            material
                .valid
                .contains(OffsetDateTime::now_utc().unix_timestamp()),
            "intermediate outside its validity period"
        );
        Ok(Self {
            material,
            machine: matches!(access, Access::SignerGroup(_)),
        })
    }

    pub(super) fn check_edge(&self, edge_uid: u32) -> Result<()> {
        ensure!(
            !self.machine || edge_uid != 0 && edge_uid != files::uid(),
            "edge and issuer require separate unprivileged identities"
        );
        Ok(())
    }

    pub fn expires_at(&self) -> i64 {
        self.material.valid.end
    }

    pub(crate) fn valid_from(&self) -> i64 {
        self.material.valid.start
    }

    pub(super) fn sign(
        &self,
        name: &str,
        spki: &[u8],
        now: OffsetDateTime,
    ) -> Result<[CertificateDer<'static>; 2]> {
        local_name(name)?;
        let key = SubjectPublicKeyInfo::from_der(spki)?;
        ensure!(
            key.algorithm() == &rcgen::PKCS_ECDSA_P256_SHA256
                && key.der_bytes().len() == 65
                && key.der_bytes()[0] == 4
                && key.subject_public_key_info() == spki,
            "unexpected public key format"
        );
        let mut params = CertificateParams::new(vec![name.to_owned()])?;
        params.distinguished_name = DistinguishedName::new();
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        self.material
            .valid
            .limit(&mut params, now, Duration::seconds(LEAF_SECONDS))?;
        let leaf = params.signed_by(&key, &self.material.issuer)?;
        Ok([leaf.into(), self.material.cert.clone()])
    }
}
