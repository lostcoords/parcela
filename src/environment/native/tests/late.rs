//! B9 fixture only. The entire test, including both browsers, runs inside
//! scripts/check-native-browser-vm --late. No transport evidence comes from
//! the browser or an installed application.
use super::{Fixture, Supervisor, native, shutdown};
use crate::{
    ingress::{Access, Backend, Channel, Listener, Opening, Publication, grant::Pairing, tailnet},
    process::VerifiedListener,
};
use anyhow::{Context, Result, bail, ensure};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use rustls::{
    pki_types::PrivatePkcs8KeyDer, server::ResolvesServerCertUsingSni, sign::CertifiedKey,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    os::unix::net::UnixStream,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader, copy_bidirectional},
    net::TcpListener,
};
use uuid::Uuid;

const PROJECT: &str = r#"
version: 1
project: shop
services:
  web:
    command: exec /usr/bin/node /suite/app-installed.mjs
    http: {healthcheck: /who}
  rails:
    command: exec /usr/bin/ruby /suite/app.rb
    env: {GEM_HOME: /suite/rails-bundle}
    http: {subdomain: rails, healthcheck: /health}
"#;

const WEB: &str = "web-shop-x4t2u7p5rb.dev.example";
const RAILS: &str = "rails-shop-f2t7w4pc6z.dev.example";
// Deliberately absent at launch. An approved browser still needs the
// project's permission for this origin.
const OTHER: &str = "other-shop-yr72zcs3fh.dev.example";

struct App(VerifiedListener);

impl Backend for App {
    fn open(&self) -> Opening<'_> {
        Box::pin(async {
            Ok(Box::new(self.0.connect().await.map_err(io::Error::other)?) as Channel)
        })
    }
}

fn certificates(
    fixture: &Fixture,
    provider: &rustls::crypto::CryptoProvider,
) -> Result<Arc<ResolvesServerCertUsingSni>> {
    let mut root = CertificateParams::default();
    root.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    root.distinguished_name.push(DnType::CommonName, "B9 guest");
    root.key_usages.push(KeyUsagePurpose::KeyCertSign);
    let key = KeyPair::generate()?;
    fs::write(
        fixture.runtime.join("ca.pem"),
        root.self_signed(&key)?.pem(),
    )?;
    let issuer = Issuer::new(root, key);
    let mut certs = ResolvesServerCertUsingSni::new();
    for name in fixture
        .endpoints
        .iter()
        .map(|e| e.hostname.as_str())
        .chain([WEB, RAILS, OTHER])
    {
        let mut params = CertificateParams::new(vec![name.to_owned()])?;
        params.distinguished_name.push(DnType::CommonName, name);
        let key = KeyPair::generate()?;
        let leaf = params.signed_by(&key, &issuer)?;
        certs.add(
            name,
            CertifiedKey::from_der(
                vec![leaf.der().clone()],
                PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
                provider,
            )?,
        )?;
    }
    Ok(Arc::new(certs))
}

// The network is synthetic. Pass unmodified browser TLS over a local
// socket pair to the private ingress with a fixed test peer.
async fn adapter(front: TcpListener, listener: tailnet::Listener, device: IpAddr) -> Result<()> {
    loop {
        let (mut browser, peer) = front.accept().await?;
        ensure!(peer.ip().is_loopback());
        let (tls, relay) = UnixStream::pair()?;
        relay.set_nonblocking(true)?;
        let mut relay = tokio::net::UnixStream::from_std(relay)?;
        let serving = listener.accept(
            tls,
            tailnet::Evidence {
                peer: listener.peer("browser", 1, std::num::NonZeroU64::MIN)?,
                source: SocketAddr::new("100.64.0.11".parse()?, peer.port()),
                destination: SocketAddr::new(device, 443),
                service: None,
            },
        )?;
        // The HTTP task returns after a successful upgrade. The WebSocket
        // owns the stream from then on, so keep relaying until socket EOF.
        tokio::spawn(serving);
        tokio::spawn(async move {
            let _ = copy_bidirectional(&mut browser, &mut relay).await;
        });
    }
}

async fn run(fixture: &Fixture, graph: &mut Supervisor) -> Result<()> {
    // Seed the checkout before the watcher starts. Adding index.html to a
    // live Vite project can trigger a full reload of the local document.
    let mut commands = BufReader::new(tokio::io::stdin()).lines();
    println!("B9 {}", json!(fixture.workspace.verified()?.source));
    ensure!(commands.next_line().await?.as_deref() == Some("start"));
    let start = Instant::now();
    loop {
        graph.tick(|_| Ok(()))?;
        if let Some(reason) = graph.failure(true) {
            bail!("{reason}");
        }
        if graph.waiting().is_empty() {
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "project startup timed out"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let listeners = |graph: &Supervisor| -> Result<_> {
        let live = native::listeners(&graph.children(), &fixture.endpoints, &fixture.ports)?;
        ensure!(live.len() == fixture.endpoints.len(), "missing listener");
        Ok(live)
    };
    let proofs = listeners(graph)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let certs = certificates(fixture, &provider)?;
    let account = Uuid::new_v4();
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 34567)).await?;
    let (local, registry) = Listener::local(vec![socket], certs.clone(), provider.clone())?;
    let mut local_task = tokio::spawn(local.run());
    let publication = Publication {
        run: 1,
        revision: 1,
    };
    let mut leases = Vec::new();
    let mut endpoints = BTreeMap::new();
    for endpoint in &fixture.endpoints {
        let claim = registry.reserve(&endpoint.hostname, account, Uuid::new_v4(), 64)?;
        leases.push(claim.bind(
            publication,
            Arc::new(App(proofs[&endpoint.service].clone())),
            Access::Local,
        )?);
        endpoints.insert(
            &endpoint.service,
            json!({"url":endpoint.public_url, "backend_port":endpoint.backend_port}),
        );
    }

    let device = "100.64.0.10".parse()?;
    let remote = tailnet::Listener::new(
        tailnet::Device {
            tailnet: "test".into(),
            fqdn: "fixture.example.ts.net".into(),
            ips: vec![device],
        },
        tailnet::Naming::Domains(HashMap::from([(account, "dev.example".into())])),
        certs,
        provider,
    )?;
    let mut claims = BTreeMap::new();
    for (id, name, service) in [
        ("web", WEB, "web"),
        ("rails", RAILS, "rails"),
        ("other", OTHER, "rails"),
    ] {
        let claim = remote.reserve(name, account, Uuid::new_v4(), 64, None)?;
        claims.insert(id, (claim, service));
    }
    let front = TcpListener::bind((Ipv4Addr::LOCALHOST, 34568)).await?;
    let mut adapter_task = tokio::spawn(adapter(front, remote, device));
    let mut share: Option<Pairing> = None;
    let mut renew = tokio::time::interval(Duration::from_secs(1));
    println!(
        "B9 {}",
        json!({
            "ca":fixture.runtime.join("ca.pem"), "local": endpoints,
            "remote":{"web":format!("https://{WEB}"),"rails":format!("https://{RAILS}"),"other":format!("https://{OTHER}")}
        })
    );
    loop {
        let line = tokio::select! {
            result = &mut local_task => { result??; bail!("local listener stopped"); },
            result = &mut adapter_task => {result??; bail!("private listener stopped"); },
            _ = renew.tick() => {
                graph.tick(|_| Ok(()))?;
                ensure!(proofs == listeners(graph)?, "app listener changed");
                ensure!(leases.iter().all(|lease| lease.renew()));
                ensure!(share.as_ref().is_none_or(Pairing::renew));
                continue;
            }
            line = commands.next_line() => line?.context("driver disconnected")?,
        };
        let (action, target) = line.split_once(' ').unwrap_or((&line, ""));
        let reply = match action {
            "share" => {
                ensure!(share.is_none() && proofs == listeners(graph)?);
                let (claim, service) = claims.get(target).context("unknown test grant")?;
                let lease = claim.bind(
                    publication,
                    Arc::new(App(proofs[*service].clone())),
                    Access::Paired,
                )?;
                share = Some(lease.pairing(Duration::from_secs(120))?);
                json!("shared")
            }
            "visitors" => json!(share.as_ref().context("no grant")?.visitors()?),
            "approve" => {
                share
                    .as_ref()
                    .context("no grant")?
                    .approve(target.parse()?)?;
                json!("approved")
            }
            "revoke" => {
                share
                    .as_ref()
                    .context("no grant")?
                    .revoke(target.parse()?)
                    .await?;
                json!("revoked")
            }
            "withdraw" => {
                share.take().context("no grant")?.withdraw().await?;
                json!("withdrawn")
            }
            "stop" => {
                ensure!(share.is_none() && proofs == listeners(graph)?);
                for lease in leases {
                    lease.withdraw().await?;
                }
                return Ok(());
            }
            _ => bail!("invalid fixture command"),
        };
        println!("B9 {reply}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "scripts/check-native-browser-vm --late, guest only"]
async fn browser() -> Result<()> {
    ensure!(
        fs::read_to_string("/proc/cmdline")?
            .split_whitespace()
            .any(|part| part == "parcelavm")
    );
    ensure!(
        fs::read_dir("/sys/class/net")?.all(|entry| entry.is_ok_and(|e| e.file_name() == "lo"))
    );
    let fixture = Fixture::new(PROJECT);
    let inputs = native::Inputs {
        candidates: BTreeMap::from([
            ("web".into(), vec![format!("https://{WEB}")]),
            ("rails".into(), vec![format!("https://{RAILS}")]),
        ]),
        ..Default::default()
    };
    let nodes = native::plan(
        &fixture.manifest,
        &fixture.workspace,
        &fixture.runtime,
        &fixture.endpoints,
        &fixture.ports,
        &inputs,
        false,
    )?;
    let mut graph = Supervisor::new(nodes, &fixture.runtime)?;
    let outcome = tokio::time::timeout(Duration::from_secs(150), run(&fixture, &mut graph)).await;
    shutdown(&mut graph);
    outcome?
}
