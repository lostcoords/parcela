//! Ephemeral certificates for the named hosts in one isolated test directory.
use anyhow::Result;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rustls::{pki_types::PrivatePkcs8KeyDer, sign::CertifiedKey};
use std::{io::Write, os::unix::fs::OpenOptionsExt};

pub fn server(
    hosts: &[&str],
    control: Option<&str>,
    provider: &rustls::crypto::CryptoProvider,
) -> Result<rustls::server::ResolvesServerCertUsingSni> {
    resolve(hosts, &authority(control)?, provider)
}

/// The review control site must be ready before consent determines the
/// exact preview hostname. Keep the fixture CA key in this process only.
pub fn authority(control: Option<&str>) -> Result<Issuer<'static, KeyPair>> {
    let mut root = CertificateParams::default();
    root.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    root.distinguished_name
        .push(DnType::CommonName, "Parcela test only");
    root.key_usages.push(KeyUsagePurpose::KeyCertSign);
    let key = KeyPair::generate()?;
    let ca = root.self_signed(&key)?;
    std::fs::File::create_new("ca.pem")?.write_all(ca.pem().as_bytes())?;
    let issuer = Issuer::new(root, key);
    if let Some(hostname) = control {
        let key = KeyPair::generate()?;
        let mut params = CertificateParams::new(vec![hostname.to_owned()])?;
        params
            .extended_key_usages
            .push(ExtendedKeyUsagePurpose::ServerAuth);
        let leaf = params.signed_by(&key, &issuer)?;
        for (file, data) in [
            ("control.pem", leaf.pem()),
            ("control.key", key.serialize_pem()),
        ] {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(file)?
                .write_all(data.as_bytes())?;
        }
    }
    Ok(issuer)
}

pub fn resolve(
    hosts: &[&str],
    issuer: &Issuer<'_, KeyPair>,
    provider: &rustls::crypto::CryptoProvider,
) -> Result<rustls::server::ResolvesServerCertUsingSni> {
    let mut certs = rustls::server::ResolvesServerCertUsingSni::new();
    for &hostname in hosts {
        let key = KeyPair::generate()?;
        let mut params = CertificateParams::new(vec![hostname.to_owned()])?;
        params.distinguished_name.push(DnType::CommonName, hostname);
        params
            .extended_key_usages
            .push(ExtendedKeyUsagePurpose::ServerAuth);
        let leaf = params.signed_by(&key, issuer)?;
        let certificate = CertifiedKey::from_der(
            vec![leaf.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
            provider,
        )?;

        certs.add(hostname, certificate)?;
    }
    Ok(certs)
}
