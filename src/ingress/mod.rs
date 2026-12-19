//! Native HTTPS. The released CLI stays on its maintained backend while
//! the machine and account boundaries are exercised independently.
mod backend;
mod forward;
mod framing;
pub mod grant;
mod http1;
mod http2;
mod lease;
mod lifetime;
mod policy;

pub use backend::{Backend, Channel, Opening, Transport};
pub use grant::{Grant, Grants};
pub use lease::{Lease, Publication};

use anyhow::{Result, ensure};
use lease::Reservation;
use rustls::{ServerConfig, server::ResolvesServerCertUsingSni, sign::CertifiedKey};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, Ipv6Addr, SocketAddrV4},
    num::NonZeroU16,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, watch},
    task::JoinSet,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

pub struct Binding {
    pub hostname: String,
    pub account: Uuid,
    pub certificate: CertifiedKey,
}

struct Limits {
    streams: Arc<Semaphore>,
    connections: Arc<Semaphore>,
}

struct Entry {
    reservation: Arc<Reservation>,
    limits: Arc<Limits>,
    // Retirement closes existing connections' admission. A previously
    // negotiated TLS connection can never see a reassigned route.
    _lifetime: watch::Sender<()>,
}

#[derive(Default)]
struct Names {
    entries: HashMap<String, Arc<Entry>>,
    accounts: HashMap<Uuid, Arc<Limits>>,
}

#[derive(Clone)]
pub struct Registry {
    port: u16,
    names: Arc<RwLock<Names>>,
    stopped: watch::Receiver<()>,
    header_deadline: Duration,
}

impl Registry {
    fn entry(&self, hostname: &str) -> Option<Arc<Entry>> {
        self.names
            .read()
            .expect("route directory")
            .entries
            .get(hostname)
            .cloned()
    }

    pub fn reserve(&self, hostname: &str, account: Uuid, streams: usize) -> Result<()> {
        ensure!(self.stopped.has_changed().is_ok(), "listener stopped");
        ensure!(policy::valid_name(hostname), "invalid local hostname");
        ensure!((1..=4096).contains(&streams), "invalid stream limit");
        let mut names = self.names.write().expect("route directory");
        ensure!(!names.entries.contains_key(hostname), "duplicate hostname");
        let limits = names
            .accounts
            .entry(account)
            .or_insert_with(|| {
                Arc::new(Limits {
                    streams: Arc::new(Semaphore::new(streams)),
                    connections: Arc::new(Semaphore::new(96)),
                })
            })
            .clone();
        let (lifetime, stopped) = watch::channel(());
        names.entries.insert(
            hostname.to_owned(),
            Arc::new(Entry {
                reservation: Arc::new(Reservation::new(account, stopped)),
                limits,
                _lifetime: lifetime,
            }),
        );
        Ok(())
    }

    pub fn retire(&self, hostname: &str) {
        self.names
            .write()
            .expect("route directory")
            .entries
            .remove(hostname);
    }

    pub fn bind(
        &self,
        hostname: &str,
        account: Uuid,
        publication: Publication,
        backend: Arc<dyn Backend>,
        grants: Option<Grants>,
    ) -> Result<Lease> {
        ensure!(self.stopped.has_changed().is_ok(), "listener stopped");
        self.entry(hostname)
            .ok_or_else(|| anyhow::anyhow!("unreserved hostname"))?
            .reservation
            .bind(account, publication, backend, grants)
    }

    /// In-process fixture only. The wire protocol has no dial-target field.
    pub fn publish(
        &self,
        hostname: &str,
        account: Uuid,
        publication: Publication,
        port: NonZeroU16,
    ) -> Result<Lease> {
        ensure!(port.get() != self.port, "cannot proxy to the listener");
        self.bind(
            hostname,
            account,
            publication,
            Arc::new(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port.get())),
            None,
        )
    }
}

struct ServerLifetime {
    _sender: watch::Sender<()>,
    names: Arc<RwLock<Names>>,
}

impl Drop for ServerLifetime {
    fn drop(&mut self) {
        self.names.write().expect("route directory").entries.clear();
    }
}

pub struct Listener {
    _lifetime: ServerLifetime,
    sockets: Vec<TcpListener>,
    tls: TlsAcceptor,
    routes: Registry,
}

impl Listener {
    /// Construct a fixed-name fixture. Machine services supply a dynamic,
    /// independently validated certificate resolver through `local`.
    pub fn new(
        socket: TcpListener,
        bindings: impl IntoIterator<Item = Binding>,
        provider: Arc<rustls::crypto::CryptoProvider>,
    ) -> Result<(Self, Registry)> {
        let mut certs = ResolvesServerCertUsingSni::new();
        let mut names = Vec::new();
        for Binding {
            hostname,
            account,
            certificate,
        } in bindings
        {
            certificate.keys_match()?;
            certs.add(&hostname, certificate)?;
            names.push((hostname, account));
        }
        ensure!(!names.is_empty(), "no local bindings");
        let (listener, routes) = Self::local(vec![socket], Arc::new(certs), provider)?;
        for (name, account) in names {
            routes.reserve(&name, account, 32)?;
        }
        Ok((listener, routes))
    }

    pub fn local(
        sockets: Vec<TcpListener>,
        certs: Arc<dyn rustls::server::ResolvesServerCert>,
        provider: Arc<rustls::crypto::CryptoProvider>,
    ) -> Result<(Self, Registry)> {
        let port = sockets
            .first()
            .ok_or_else(|| anyhow::anyhow!("no sockets"))?
            .local_addr()?
            .port();
        for socket in &sockets {
            let addr = socket.local_addr()?;
            ensure!(
                addr.port() == port
                    && (addr.ip() == Ipv4Addr::LOCALHOST || addr.ip() == Ipv6Addr::LOCALHOST),
                "local listener requires exact loopback addresses on one port"
            );
        }
        let (lifetime, stopped) = watch::channel(());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(certs);
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        // Revalidate SNI and the currently authorized chain on every connection.
        config.send_tls13_tickets = 0;
        config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
        let routes = Registry {
            port,
            names: Arc::default(),
            stopped,
            header_deadline: Duration::from_secs(60),
        };
        Ok((
            Self {
                _lifetime: ServerLifetime {
                    _sender: lifetime,
                    names: routes.names.clone(),
                },
                sockets,
                tls: TlsAcceptor::from(Arc::new(config)),
                routes: routes.clone(),
            },
            routes,
        ))
    }

    pub fn with_header_deadline(mut self, deadline: Duration) -> Self {
        self.routes.header_deadline = deadline;
        self
    }

    pub async fn run(self) -> std::io::Result<()> {
        let capacity = Arc::new(Semaphore::new(256));
        let mut loops = JoinSet::new();
        for socket in self.sockets {
            loops.spawn(accept(
                socket,
                self.tls.clone(),
                self.routes.clone(),
                capacity.clone(),
            ));
        }
        let outcome = loops
            .join_next()
            .await
            .expect("listener")
            .map_err(std::io::Error::other)?;
        drop(self._lifetime);
        outcome
    }
}

async fn accept(
    socket: TcpListener,
    tls: TlsAcceptor,
    routes: Registry,
    capacity: Arc<Semaphore>,
) -> std::io::Result<()> {
    let mut tasks = JoinSet::new();
    loop {
        while tasks.try_join_next().is_some() {}
        let (tcp, peer) = socket.accept().await?;
        let Ok(global) = capacity.clone().try_acquire_owned() else {
            continue;
        };
        let tls = tls.clone();
        let routes = routes.clone();
        tasks.spawn(async move {
            let _ = tcp.set_nodelay(true);
            let Ok(Ok(stream)) = timeout(Duration::from_secs(5), tls.accept(tcp)).await else {
                return;
            };
            let negotiated = stream.get_ref().1;
            let Some(name) = negotiated.server_name().map(str::to_ascii_lowercase) else {
                return;
            };
            let Some(entry) = routes.entry(&name) else {
                return;
            };
            let Ok(user) = entry.limits.connections.clone().try_acquire_owned() else {
                return;
            };
            let h2 = negotiated.alpn_protocol() == Some(b"h2");
            let conn = Arc::new(forward::Connection {
                name,
                port: routes.port,
                peer: peer.ip(),
                identity: peer.ip().to_string(),
                reservation: entry.reservation.clone(),
                streams: entry.limits.streams.clone(),
                _permits: vec![global, user],
                header_deadline: routes.header_deadline,
            });
            drop(entry);
            if h2 {
                http2::serve(stream, conn).await
            } else {
                http1::serve(stream, conn).await
            }
        });
    }
}
