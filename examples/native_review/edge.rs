//! Keep certificate, listener and claim setup on the cancellable side of
//! the durable guest start. A failed setup owns no staged source or child.
use anyhow::{Context, Result};
use parcela::{
    ingress::{Claim, Listener, Registry, grant::preview::Launch},
    process::Signals,
    review::budget::Reservation,
};
use rustls::{crypto::CryptoProvider, server::ResolvesServerCertUsingSni};
use std::{net::Ipv4Addr, sync::Arc};
use tokio::net::TcpListener;
use uuid::Uuid;

pub struct Edge {
    pub launch: Launch,
    pub listener: Listener,
    pub registry: Registry,
    pub claim: Claim,
    pub signals: Signals,
}

pub async fn prepare(
    slot: &Reservation,
    id: Uuid,
    session: Uuid,
    account: Uuid,
    port: u16,
    control: u16,
    issue: impl FnOnce(&str, &CryptoProvider) -> Result<ResolvesServerCertUsingSni>,
) -> Result<Edge> {
    async {
        let launch = Launch::local_fixture(id, session, control)?;
        let name = launch.name();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let certs = issue(&name, &provider).context("issue preview certificate")?;
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .await
            .context("bind preview listener")?;
        let (listener, registry) = Listener::local(vec![socket], Arc::new(certs), provider)?;
        let claim = registry.reserve(&name, account, id, 32)?;
        Ok(Edge {
            launch,
            listener,
            registry,
            claim,
            signals: Signals::new()?,
        })
    }
    .await
    .map_err(|error| slot.failed_start(error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use parcela::review::budget::{Approved, Budget};
    use rcgen::{CertificateParams, Issuer, KeyPair};
    use std::{fs, io, os::unix::fs::PermissionsExt};

    #[tokio::test]
    async fn invalid_certificate_and_occupied_loopback_port_release_the_slot() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
        Budget::provision(root.path())?;
        let budget = Budget::open(root.path())?;
        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = occupied.local_addr()?.port();
        let issuer = Issuer::new(CertificateParams::default(), KeyPair::generate()?);
        for invalid in [true, false] {
            let id = Uuid::new_v4();
            let account = Uuid::new_v4();
            let slot = budget
                .reserve(Approved {
                    confirm_by: parcela::review::boot_time()? + std::time::Duration::from_secs(60),
                    run: id,
                    account,
                    repository: 1,
                    pull: 42,
                    actor: 2,
                    head: "a".repeat(40),
                    base: "b".repeat(40),
                    image: "c".repeat(64),
                })?
                .context("slot busy")?;
            let error = prepare(
                &slot,
                id,
                Uuid::new_v4(),
                account,
                port,
                14443,
                |name, provider| {
                    let host = if invalid { "invalid hostname" } else { name };
                    crate::pki::resolve(&[host], &issuer, provider)
                },
            )
            .await
            .err()
            .context("unexpected listener")?;
            if invalid {
                assert_eq!(error.to_string(), "issue preview certificate");
            } else {
                assert_eq!(error.to_string(), "bind preview listener");
                assert_eq!(
                    error.downcast_ref::<io::Error>().unwrap().kind(),
                    io::ErrorKind::AddrInUse
                );
            }
            assert!(budget.pending()?.is_none());
        }
        Ok(())
    }
}
