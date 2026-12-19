//! Native HTTPS. The released CLI stays on its maintained backend while
//! the machine and account boundaries are exercised independently.
mod backend;
mod forward;
mod framing;
pub mod grant;
mod hints;
mod http1;
mod http2;
pub mod issuer;
mod lease;
mod lifetime;
pub(crate) use lifetime::elapsed;
mod output;
mod policy;
mod quota;

pub use backend::{Backend, Channel, Opening, Transport};
pub use grant::Grant;
use grant::Grants;
pub use lease::{Lease, Publication};

use anyhow::{Result, ensure};
use lease::Reservation;
use rustls::ServerConfig;
use std::{
    collections::{HashMap, HashSet},
    net::{Ipv4Addr, Ipv6Addr},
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Local,
    Paired,
    /// Only an edge-allocated control hostname may terminate this route.
    Dashboard,
}

/// Opaque capability for one durable name. Old writers cannot reassign or
/// remove an origin by guessing its spelling.
#[derive(Clone)]
pub struct Claim {
    name: String,
    account: Uuid,
    id: Uuid,
    reservation: std::sync::Weak<Reservation>,
    purpose: Option<Access>,
}

impl Claim {
    pub fn bind(
        &self,
        publication: Publication,
        backend: Arc<dyn Backend>,
        access: Access,
    ) -> Result<Lease> {
        ensure!(
            self.purpose.is_none_or(|expected| expected == access),
            "wrong route purpose"
        );
        self.reservation
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("retired binding"))?
            .bind(self.account, publication, backend, access)
    }
}

/// A stopped app may link only to its own active dashboard. A weak
/// reference prevents a retired or disabled registration from surviving.
#[derive(Default)]
struct Dashboard {
    current: RwLock<Option<(String, std::sync::Weak<Reservation>)>>,
}

impl Dashboard {
    fn live(&self) -> Option<String> {
        let current = self.current.read().ok()?;
        let (name, slot) = current.as_ref()?;
        slot.upgrade()?.current()?.dashboard.then(|| name.clone())
    }
}

struct Limits {
    dashboard: Arc<Dashboard>,
    streams: Arc<quota::Quota>,
    connections: Arc<Semaphore>,
}

struct Entry {
    local_app: bool,
    id: Uuid,
    account: Uuid,
    reservation: Arc<Reservation>,
    limits: Arc<Limits>,
    // Retirement closes existing connections' admission. A previously
    // negotiated TLS connection can never see a reassigned route.
    _lifetime: watch::Sender<()>,
}

#[derive(Default)]
struct Names {
    retired: HashSet<String>,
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

    pub fn reserve(
        &self,
        hostname: &str,
        account: Uuid,
        id: Uuid,
        streams: usize,
    ) -> Result<Claim> {
        self.reserve_for(hostname, account, id, streams, None)
    }

    pub(crate) fn reserve_for(
        &self,
        hostname: &str,
        account: Uuid,
        id: Uuid,
        streams: usize,
        purpose: Option<Access>,
    ) -> Result<Claim> {
        ensure!(self.stopped.has_changed().is_ok(), "listener stopped");
        ensure!(policy::valid_name(hostname), "invalid local hostname");
        ensure!((1..=4096).contains(&streams), "invalid stream limit");
        let mut names = self.names.write().expect("route directory");
        ensure!(
            !names.entries.contains_key(hostname) && !names.retired.contains(hostname),
            "duplicate or retired hostname"
        );
        ensure!(!account.is_nil() && !id.is_nil(), "invalid reservation");
        ensure!(names.entries.len() < 65536, "name limit");
        ensure!(
            names.accounts.contains_key(&account) || names.accounts.len() < 1024,
            "enrollment limit"
        );
        let limits = names
            .accounts
            .entry(account)
            .or_insert_with(|| {
                Arc::new(Limits {
                    dashboard: Arc::default(),
                    streams: Arc::new(quota::Quota::new(streams)),
                    connections: Arc::new(Semaphore::new(96)),
                })
            })
            .clone();
        ensure!(
            limits.streams.limit() == streams,
            "account quota changed without policy reload"
        );
        let (lifetime, stopped) = watch::channel(());
        let reservation = Arc::new(Reservation::new(account, stopped));
        if purpose == Some(Access::Dashboard) {
            let mut current = limits.dashboard.current.write().expect("dashboard");
            ensure!(
                current
                    .as_ref()
                    .is_none_or(|(_, slot)| slot.upgrade().is_none_or(|r| r.current().is_none())),
                "active dashboard already reserved"
            );
            *current = Some((hostname.to_owned(), Arc::downgrade(&reservation)));
        }
        let claim = Claim {
            purpose,
            name: hostname.into(),
            id,
            account,
            reservation: Arc::downgrade(&reservation),
        };
        names.entries.insert(
            hostname.to_owned(),
            Arc::new(Entry {
                local_app: purpose == Some(Access::Local),
                reservation,
                id,
                account,
                limits,
                _lifetime: lifetime,
            }),
        );
        Ok(claim)
    }

    pub(crate) fn streams_in_use(&self, account: Uuid) -> usize {
        self.names
            .read()
            .expect("route directory")
            .accounts
            .get(&account)
            .map_or(0, |limits| limits.streams.used())
    }

    pub(crate) fn quota(&self, account: Uuid, streams: usize) {
        if let Some(limits) = self
            .names
            .read()
            .expect("route directory")
            .accounts
            .get(&account)
        {
            limits.streams.resize(streams);
        }
    }

    pub fn retire(&self, claim: &Claim) -> bool {
        self.detach(claim, true)
    }

    /// Machine reservations have their permanent tombstones in SQLite.
    pub(crate) fn forget_durable(&self, claim: &Claim) -> bool {
        self.detach(claim, false)
    }

    fn detach(&self, claim: &Claim, tombstone: bool) -> bool {
        let mut names = self.names.write().expect("route directory");
        if !names.entries.get(&claim.name).is_some_and(|entry| {
            entry.id == claim.id
                && entry.account == claim.account
                && claim
                    .reservation
                    .ptr_eq(&Arc::downgrade(&entry.reservation))
        }) {
            return false;
        }
        if let Some(entry) = names.entries.remove(&claim.name) {
            entry._lifetime.send_replace(());
        }
        if tombstone {
            names.retired.insert(claim.name.clone());
        }
        if !names
            .entries
            .values()
            .any(|entry| entry.account == claim.account)
        {
            names.accounts.remove(&claim.account);
        }
        true
    }
}

struct ServerLifetime {
    _sender: watch::Sender<()>,
    names: Arc<RwLock<Names>>,
}

impl Drop for ServerLifetime {
    fn drop(&mut self) {
        for (_, entry) in self.names.write().expect("route directory").entries.drain() {
            entry._lifetime.send_replace(());
        }
    }
}

pub struct Listener {
    _lifetime: ServerLifetime,
    sockets: Vec<TcpListener>,
    tls: TlsAcceptor,
    routes: Registry,
}

impl Listener {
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
            let handshake = async {
                let hello =
                    tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), tcp)
                        .await
                        .ok()?;
                let name = hello.client_hello().server_name()?.to_ascii_lowercase();
                let entry = routes.entry(&name)?;
                let user = entry.limits.connections.clone().try_acquire_owned().ok()?;
                let stream = hello.into_stream(tls.config().clone()).await.ok()?;
                if !routes
                    .entry(&name)
                    .is_some_and(|current| Arc::ptr_eq(&entry, &current))
                {
                    return None;
                }
                Some((name, entry, user, stream))
            };
            let Ok(Some((name, entry, user, stream))) =
                timeout(Duration::from_secs(5), handshake).await
            else {
                return;
            };
            let h2 = stream.get_ref().1.alpn_protocol() == Some(b"h2");
            let conn = Arc::new(forward::Connection {
                name,
                port: routes.port,
                peer: peer.ip(),
                identity: peer.ip().to_string(),
                dashboard: entry.local_app.then(|| entry.limits.dashboard.clone()),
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
