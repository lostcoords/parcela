//! Test driver for scripts/check-native.mjs. No external listener or key store.
//! The caller owns the temporary working directory and three test ports.
use anyhow::{Context, Result, ensure};
use parcela::ingress::grant::Pairing;
use parcela::ingress::{Access, Backend, Channel, Grant, Lease, Listener, Opening, Publication};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rustls::{pki_types::PrivatePkcs8KeyDer, sign::CertifiedKey};
use std::{io::Write, net::Ipv4Addr, num::NonZeroU16, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpListener,
};
use uuid::Uuid;

struct Binding {
    hostname: String,
    account: Uuid,
    certificate: CertifiedKey,
}
struct TestApp(NonZeroU16);
impl Backend for TestApp {
    fn open(&self) -> Opening<'_> {
        Box::pin(async {
            let socket =
                tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, self.0.get())).await?;
            socket.set_nodelay(true)?;
            Ok(Box::new(socket) as Channel)
        })
    }
}

const NAMES: [&str; 2] = ["alpha.localhost", "beta.localhost"];

fn bindings(
    accounts: [Uuid; 2],
    provider: &rustls::crypto::CryptoProvider,
) -> Result<Vec<Binding>> {
    let mut root = CertificateParams::default();
    root.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    root.distinguished_name
        .push(DnType::CommonName, "Parcela test only");
    root.key_usages.push(KeyUsagePurpose::KeyCertSign);
    let key = KeyPair::generate()?;
    let ca = root.self_signed(&key)?;
    std::fs::File::create_new("ca.pem")?.write_all(ca.pem().as_bytes())?;
    let issuer = Issuer::new(root, key);
    let mut names = Vec::new();
    for (hostname, account) in NAMES.into_iter().zip(accounts) {
        let key = KeyPair::generate()?;
        let mut params = CertificateParams::new(vec![hostname.to_owned()])?;
        params.distinguished_name.push(DnType::CommonName, hostname);
        params
            .extended_key_usages
            .push(ExtendedKeyUsagePurpose::ServerAuth);
        let leaf = params.signed_by(&key, &issuer)?;
        let certificate = CertifiedKey::from_der(
            vec![leaf.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
            provider,
        )?;
        names.push(Binding {
            hostname: hostname.to_owned(),
            account,
            certificate,
        });
    }
    Ok(names)
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    let ports = std::env::args()
        .skip(1)
        .map(|n| n.parse::<NonZeroU16>())
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(
        ports.len() == 3
            && ports.iter().all(|p| p.get() >= 1024)
            && ports[0] != ports[1]
            && ports[0] != ports[2]
            && ports[1] != ports[2],
        "supply three distinct test ports"
    );
    let accounts = [Uuid::new_v4(), Uuid::new_v4()];
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, ports[0].get())).await?;
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut certs = rustls::server::ResolvesServerCertUsingSni::new();
    let bindings = bindings(accounts, &provider)?;
    for binding in bindings {
        ensure!(accounts.contains(&binding.account), "invalid fixture");
        certs.add(&binding.hostname, binding.certificate)?;
    }
    let (server, registry) = Listener::local(vec![socket], std::sync::Arc::new(certs), provider)?;
    let claims = NAMES
        .iter()
        .zip(accounts)
        .map(|(name, account)| registry.reserve(name, account, Uuid::new_v4(), 32))
        .collect::<Result<Vec<_>>>()?;
    let mut running = tokio::spawn(server.with_header_deadline(Duration::from_secs(2)).run());
    let mut grants: [Option<Grant>; 2] = [None, None];
    let mut leases: [Option<Lease>; 2] = [None, None];
    let mut pairing: Option<Pairing> = None;
    let mut revisions = [0, 0];
    let mut renew = tokio::time::interval(Duration::from_secs(1));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    println!("ready");
    loop {
        let command = tokio::select! {
            outcome = &mut running => {
                outcome.context("server task")??;
                anyhow::bail!("server stopped");
            }
            _ = renew.tick() => {
                if let Some(share) = &pairing {
                    ensure!(share.renew(), "fixture pairing expired");
                }
                for lease in leases.iter().flatten() {
                    ensure!(lease.renew(), "fixture lease expired");
                }
                continue;
            }
            line = lines.next_line() => line?,
        };
        let Some(command) = command else { break };
        if command == "share-b" {
            revisions[1] += 1;
            let lease = claims[1].bind(
                Publication {
                    run: 1,
                    revision: revisions[1],
                },
                std::sync::Arc::new(TestApp(ports[2])),
                Access::Paired,
            )?;
            pairing = Some(lease.pairing(Duration::from_secs(3600))?);
            println!("shared");
            continue;
        }
        if command == "unshare-b" {
            pairing.take().context("share absent")?.withdraw().await?;
            println!("unshared");
            continue;
        }
        if let Some(share) = &pairing {
            if command == "visitors" {
                println!("{}", serde_json::to_string(&share.visitors()?)?);
                continue;
            }
            if let Some((action, id)) = command.split_once(' ') {
                let id = Uuid::parse_str(id)?;
                let result = match action {
                    "approve" => share.approve(id),
                    "revoke" => share.revoke(id).await,
                    _ => anyhow::bail!("unknown pairing action"),
                };
                println!("{}", if result.is_ok() { "ok" } else { "refused" });
                continue;
            }
        }
        if command == "pair-b" {
            revisions[1] += 1;
            let lease = claims[1].bind(
                Publication {
                    run: 1,
                    revision: revisions[1],
                },
                std::sync::Arc::new(TestApp(ports[2])),
                Access::Paired,
            )?;
            for (i, entry) in grants.iter_mut().enumerate() {
                *entry = Some(lease.approve(
                    "127.0.0.1",
                    &format!("{i:032}"),
                    Duration::from_secs(60),
                )?);
            }
            leases[1] = Some(lease);
            println!("paired");
            continue;
        }
        if command == "revoke" {
            grants[0].take().context("grant absent")?.revoke().await?;
            println!("revoked");
            continue;
        }
        let idx = match command.as_str() {
            "add-a" | "drop-a" => 0,
            "add-b" | "drop-b" => 1,
            "exit" => break,
            _ => anyhow::bail!("unexpected fixture command"),
        };
        if command.starts_with("add-") {
            revisions[idx] += 1;
            let publication = Publication {
                run: 1,
                revision: revisions[idx],
            };
            match claims[idx].bind(
                publication,
                std::sync::Arc::new(TestApp(ports[idx + 1])),
                Access::Local,
            ) {
                Ok(lease) => {
                    leases[idx] = Some(lease);
                    println!("added");
                }
                Err(_) if leases[idx].is_some() => println!("conflict"),
                Err(e) => return Err(e),
            }
        } else {
            leases[idx]
                .take()
                .context("lease absent")?
                .withdraw()
                .await?;
            if idx == 1 {
                grants = [None, None];
            }
            println!("removed");
        }
    }
    Ok(())
}
