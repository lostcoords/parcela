//! The synthetic Go test owns the device and drives browser requests. It
//! links this module into its process, so Device::accept calls exactly the
//! exported production ABI. There is no interprocess listener or proxy.
use anyhow::{Context, Result, ensure};
use parcela::ingress::{
    Access, Backend, Channel, Claim, Grant, Lease, Opening, Publication as Run,
    grant::{Pairing, VisitorState},
    tailnet,
};
use parcela_tsnet::{Authority, Destination, Device, LossReason, Naming, Peer, Publication};
use rustls::{
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    server::{ClientHello, ResolvesServerCert, ResolvesServerCertUsingSni},
    sign::CertifiedKey,
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    mem::ManuallyDrop,
    net::IpAddr,
    num::NonZeroU64,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    runtime::Runtime,
    task::JoinSet,
};
use uuid::Uuid;

#[derive(Deserialize)]
struct KeyPair {
    chain: String,
    key: String,
}

#[derive(Deserialize)]
struct Route {
    name: String,
    publication: Option<Publication>,
    ips: Option<Vec<IpAddr>>,
    wildcard: Option<KeyPair>,
}

impl Route {
    fn verify_service(&self, device: &Device) -> Result<tailnet::Service> {
        let publication = self.publication.context("missing Service activation")?;
        let active = device.service(publication)?;
        ensure!(
            active.fqdn == self.name
                && Some(&active.ips) == self.ips.as_ref()
                && active.sole_host == device.status(None)?.node,
            "changed Service binding"
        );
        Ok(tailnet::Service {
            publication: publication.id(),
            ips: active.ips,
        })
    }
}

#[derive(Debug)]
struct Certificates(RwLock<ResolvesServerCertUsingSni>);

impl Certificates {
    fn install(&self, name: &str, chain: &str, key: &str) -> Result<()> {
        let key = PrivateKeyDer::from_pem_slice(key.as_bytes())?;
        let chain = CertificateDer::pem_slice_iter(chain.as_bytes()).collect::<Result<_, _>>()?;
        let key =
            CertifiedKey::from_der(chain, key, &rustls::crypto::aws_lc_rs::default_provider())?;
        self.0.write().expect("certificates").add(name, key)?;
        Ok(())
    }
}

impl ResolvesServerCert for Certificates {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.0.read().ok()?.resolve(hello)
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    ClosedBridge,
    Start {
        device: NonZeroU64,
        naming: Naming,
        routes: Vec<Route>,
    },
    Accept,
    Refused,
    DeviceProbe {
        owner: bool,
    },
    Control {
        same: bool,
    },
    ReviewPeer {
        peer: Peer,
        live: bool,
    },
    Recheck {
        live: bool,
    },
    Loss {
        reason: LossReason,
    },
    RestoreControl,
    Approve {
        name: String,
        peer: Peer,
        grant: u32,
    },
    Revoke {
        grant: u32,
    },
    Withdraw {
        name: String,
    },
    Reactivate {
        route: Route,
    },
    Pair {
        name: String,
    },
    Confirm {
        name: String,
        peer: Peer,
        code: String,
    },
    Stop,
}

struct Fixture {
    // Go keeps the real transport alive across the edge-restart test.
    device: ManuallyDrop<Device>,
    control: Option<Authority>,
    listener: tailnet::Listener,
    claims: HashMap<String, Claim>,
    certs: Arc<Certificates>,
    leases: HashMap<String, Lease>,
    pairings: HashMap<String, Pairing>,
    grants: HashMap<u32, Grant>,
    tasks: JoinSet<()>,
    runtime: Runtime,
}

impl Fixture {
    fn start(generation: NonZeroU64, naming: Naming, routes: Vec<Route>) -> Result<Self> {
        let device = Device::fixture(generation);
        let identity = device.status(None)?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let certs = Arc::new(Certificates(RwLock::new(ResolvesServerCertUsingSni::new())));
        let mut bindings = Vec::new();
        let mut zones = HashMap::new();
        for route in routes {
            ensure!(
                matches!(naming, Naming::Services) == route.publication.is_some(),
                "route conflicts with transport naming policy"
            );
            let owner = Uuid::new_v4();
            let (chain, key, service) = if let Some(p) = route.publication {
                let service = route.verify_service(&device)?;
                let cert = device.certificate(Some(p))?;
                (cert.chain, cert.key, Some(service))
            } else {
                let (_, zone) = route.name.split_once('.').context("missing test zone")?;
                zones.insert(owner, zone.to_owned());
                let cert = route.wildcard.context("missing private wildcard")?;
                (cert.chain, zeroize::Zeroizing::new(cert.key), None)
            };
            certs.install(&route.name, &chain, &key)?;
            bindings.push((owner, route.name, service));
        }
        let naming = match naming {
            Naming::Services => tailnet::Naming::Services,
            Naming::Domains => tailnet::Naming::Domains(zones),
        };
        let listener = tailnet::Listener::new(
            tailnet::Device {
                tailnet: identity.tailnet,
                fqdn: identity.fqdn,
                ips: identity.ips,
            },
            naming,
            certs.clone(),
            provider,
        )?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let mut leases = HashMap::new();
        let mut claims = HashMap::new();
        for (owner, name, service) in bindings {
            let claim = listener.reserve(&name, owner, Uuid::new_v4(), 1, service)?;
            let app = Arc::new(App(name.clone()));
            let run = Run {
                run: 1,
                revision: 1,
            };
            for wrong in [Access::Local, Access::Dashboard] {
                ensure!(
                    claim.bind(run, app.clone(), wrong).is_err(),
                    "unpaired route admitted"
                );
            }
            leases.insert(name.clone(), claim.bind(run, app, Access::Paired)?);
            claims.insert(name, claim);
        }
        Ok(Self {
            device,
            control: None,
            listener,
            claims,
            certs,
            leases,
            pairings: HashMap::new(),
            grants: HashMap::new(),
            tasks: JoinSet::new(),
            runtime,
        })
    }

    fn apply(&mut self, command: Command) -> Result<()> {
        let _entered = self.runtime.enter();
        while let Some(result) = self.tasks.try_join_next() {
            result?;
        }
        ensure!(
            self.leases.values().all(Lease::renew) && self.pairings.values().all(Pairing::renew),
            "test route expired"
        );
        match command {
            // Adapter checks only. No dashboard route or browser session is
            // created. Drop the socket before the next terminal recheck.
            Command::Control { same } => {
                let stream = self.device.accept()?.context("missing device stream")?;
                let authority = stream.control.context("missing control authority")?;
                ensure!(stream.listener == Destination::Node, "Service control");
                ensure!((self.control.as_ref() == Some(&authority)) == same);
                self.device.recheck(&authority)?;
                self.control = Some(authority);
            }
            Command::ReviewPeer { peer, live } => {
                let checked = self.device.review_peer(&peer);
                if live {
                    checked?;
                } else {
                    ensure!(checked.unwrap_err().code() == "peer_denied");
                }
            }
            Command::Recheck { live } => {
                let a = self.control.as_ref().context("missing proof")?;
                if live {
                    self.device.recheck(a)?;
                    ensure!(self.device.loss()?.is_none());
                } else {
                    ensure!(self.device.recheck(a).unwrap_err().code() == "peer_denied");
                }
            }
            Command::Loss { reason } => {
                let loss = self.device.loss()?.context("missing revocation")?;
                ensure!(self.control.as_ref() == Some(&loss.authority) && reason == loss.reason);
                ensure!(self.device.loss()?.as_ref() == Some(&loss));
                ensure!(self.device.forget_control(&loss.authority.binding).is_err());
                self.device.acknowledge(&loss)?;
                ensure!(self.device.acknowledge(&loss).is_err());
            }
            Command::RestoreControl => {
                let a = self.control.as_ref().context("missing proof")?;
                self.device.forget_control(&a.binding)?;
                let mut wrong = a.binding.clone();
                wrong.user = wrong.user.checked_add(1).context("test user overflow")?;
                ensure!(self.device.restore_control(&wrong).is_err());
                let lost = self.device.loss()?.context("missing stale binding loss")?;
                ensure!(lost.reason == LossReason::IdentityLost && lost.authority.binding == wrong);
                self.device.acknowledge(&lost)?;
                self.device.restore_control(&a.binding)?;
                ensure!(self.device.recheck(a).is_err());
            }
            Command::Refused => ensure!(self.device.accept()?.is_none()),
            Command::Accept | Command::DeviceProbe { .. } => {
                let stream = self.device.accept()?.context("no verified connection")?;
                let service = match stream.listener {
                    Destination::Node => None,
                    Destination::Service { publication, fqdn } => Some((publication.id(), fqdn)),
                };
                let mut peer = self.listener.peer(
                    &stream.peer.node,
                    stream.peer.user,
                    stream.peer.incarnation,
                )?;
                if stream.control_only {
                    peer.control_only();
                }
                let evidence = tailnet::Evidence {
                    peer,
                    source: stream.source,
                    destination: stream.destination,
                    service,
                };
                if let Command::DeviceProbe { owner } = command {
                    ensure!(stream.control_only == owner);
                    if owner {
                        ensure!(stream.control == self.control);
                        let proof = self.control.as_ref().context("missing watched owner")?;
                        self.device.recheck(proof)?;
                        let cert = self.device.certificate(None)?;
                        let device = self.device.status(None)?;
                        self.certs.install(&device.fqdn, &cert.chain, &cert.key)?;
                    }
                    self.tasks.spawn(self.listener.accept_device(
                        stream.tls,
                        evidence,
                        move |mut channel, http2| async move {
                            // A TLS reachability probe only. No dashboard HTTP
                            // handler, browser credentials or account agent.
                            if owner && !http2 {
                                let _ = channel.write_all(b"control").await;
                                let _ = channel.shutdown().await;
                            }
                        },
                    )?);
                } else {
                    self.tasks
                        .spawn(self.listener.accept(stream.tls, evidence)?);
                }
            }
            Command::Approve { name, peer, grant } => {
                let lease = self.leases.get(&name).context("missing route")?;
                let peer = self
                    .listener
                    .peer(&peer.node, peer.user, peer.incarnation)?;
                ensure!(!self.grants.contains_key(&grant), "duplicate test grant");
                let token = format!("{grant:032}");
                self.grants.insert(
                    grant,
                    lease.approve(&peer.identity(), &token, Duration::from_secs(60))?,
                );
            }
            Command::Revoke { grant } => {
                let grant = self.grants.remove(&grant).context("missing grant")?;
                self.runtime.block_on(grant.revoke())?;
            }
            Command::Withdraw { name } => {
                if let Some(pairing) = self.pairings.remove(&name) {
                    self.runtime.block_on(pairing.withdraw())?;
                } else {
                    let lease = self.leases.remove(&name).context("missing route")?;
                    self.runtime.block_on(lease.withdraw())?;
                }
            }
            Command::Pair { name } => {
                let lease = self.leases.remove(&name).context("missing route")?;
                self.pairings
                    .insert(name, lease.pairing(Duration::from_secs(60))?);
            }
            Command::Confirm { name, peer, code } => {
                let pairing = self.pairings.get(&name).context("missing pairing")?;
                let id = self
                    .listener
                    .peer(&peer.node, peer.user, peer.incarnation)?
                    .identity();
                let visitor = pairing
                    .visitors()?
                    .into_iter()
                    .find(|v| {
                        v.state == VisitorState::Requested
                            && v.peer == id
                            && v.code.as_ref() == Some(&code)
                    })
                    .context("no matching request and comparison code")?;
                pairing.approve(visitor.id)?;
            }
            Command::Reactivate { route } => {
                ensure!(!self.leases.contains_key(&route.name), "withdraw first");
                let binding = route.verify_service(&self.device)?;
                let run = Run {
                    run: 1,
                    revision: binding.publication.get(),
                };
                let cert = self.device.certificate(route.publication)?;
                let claim = self
                    .claims
                    .get_mut(&route.name)
                    .context("unknown Service")?;
                self.certs.install(&route.name, &cert.chain, &cert.key)?;
                *claim = self.listener.reactivate_service(claim, binding)?;
                let app = Arc::new(App(route.name.clone()));
                self.leases
                    .insert(route.name, claim.bind(run, app, Access::Paired)?);
            }
            _ => anyhow::bail!("unexpected fixture command"),
        }
        Ok(())
    }
}

// One in-memory HTTP/1 app per test account. Echo the exact request seen by
// the selected app, or hold its response open until the stream is cancelled.
struct App(String);

impl Backend for App {
    fn open(&self) -> Opening<'_> {
        Box::pin(async move {
            let (client, server) = tokio::io::duplex(8192);
            let name = self.0.clone();
            tokio::spawn(async move {
                let mut app = BufReader::new(server);
                let mut body = String::new();
                while !body.ends_with("\r\n\r\n") {
                    if app.read_line(&mut body).await? == 0 {
                        return Ok::<_, std::io::Error>(());
                    }
                }
                if body.starts_with("GET /stream ") {
                    app.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nopen")
                        .await?;
                    let _ = app.read(&mut [0]).await?;
                } else {
                    let body = format!("{name}\n{body}");
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nCache-Control: public\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    app.write_all(response.as_bytes()).await?;
                }
                Ok(())
            });
            Ok(Box::new(client) as Channel)
        })
    }
}

fn command(input: &[u8]) -> Result<()> {
    static EDGE: Mutex<Option<Fixture>> = Mutex::new(None);
    let mut edge = EDGE.lock().expect("fixture");
    match serde_json::from_slice(input)? {
        Command::ClosedBridge => {
            use std::{
                io::{ErrorKind, IoSlice, Write},
                os::unix::net::UnixStream,
            };
            // Force the same writev as rustls flushing close_notify on a
            // worker after the Go side has revoked its end of the socket.
            let result = std::thread::spawn(|| {
                let (mut stream, peer) = UnixStream::pair()?;
                drop(peer);
                stream.write_vectored(&[IoSlice::new(b"header"), IoSlice::new(b"payload")])
            })
            .join()
            .expect("closed bridge worker");
            ensure!(result.is_err_and(|e| e.kind() == ErrorKind::BrokenPipe));
        }
        Command::Start {
            device,
            naming,
            routes,
        } => {
            ensure!(edge.is_none(), "edge already running");
            *edge = Some(Fixture::start(device, naming, routes)?);
        }
        Command::Stop => *edge = None,
        op => edge.as_mut().context("edge stopped")?.apply(op)?,
    }
    Ok(())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ParcelaSyntheticEdge(data: *const u8, len: i32) -> i32 {
    if data.is_null() || !(1..=65536).contains(&len) {
        return -1;
    }
    // SAFETY: the Go fixture lends this byte slice only for the synchronous
    // call. All decoded fields are owned before any asynchronous work starts.
    let input = unsafe { std::slice::from_raw_parts(data, len as usize) };
    match std::panic::catch_unwind(|| command(input)) {
        Ok(Ok(())) => 0,
        Ok(Err(err)) => {
            eprintln!("synthetic edge failed: {err:#}");
            -1
        }
        Err(_) => -1,
    }
}
