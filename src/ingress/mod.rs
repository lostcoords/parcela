//! HTTPS admission, routing and forwarding for the installation.
pub(crate) const DASHBOARD_STREAMS: usize = 8;
pub(crate) const IDLE_UPSTREAMS: usize = 32;

mod backend;
mod forward;
mod framing;
pub mod grant;
mod hints;
mod http1;
mod http2;
pub mod issuer;
pub mod lan;
mod lease;
pub(crate) mod lifetime;
pub(crate) use lifetime::{Drain, elapsed};
mod output;
mod policy;
mod quota;
pub(crate) mod shortcut;
#[cfg(feature = "private-ingress")]
pub mod tailnet;

pub use backend::{Backend, Channel, LocalConnection, LocalRequest, Opening, Transport};
pub use grant::Grant;
use grant::Grants;
pub use lease::{Lease, Publication, Witness};

use anyhow::{Result, ensure};
use lease::Reservation;
use rustls::ServerConfig;
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    task::JoinSet,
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
    control_connections: Arc<Semaphore>,
    control_streams: Arc<quota::Quota>,
    private_connections: Arc<Semaphore>,
}

impl Limits {
    fn new(streams: usize) -> Self {
        Self {
            dashboard: Arc::default(),
            streams: Arc::new(quota::Quota::new(streams)),
            connections: Arc::new(Semaphore::new(96)),
            // An unapproved visitor must never exhaust the local
            // controls needed to deny requests or end a share.
            control_connections: Arc::new(Semaphore::new(12)),
            control_streams: Arc::new(quota::Quota::new(DASHBOARD_STREAMS)),
            private_connections: Arc::new(Semaphore::new(32)),
        }
    }
}

enum Binding {
    Shortcut(Arc<shortcut::Shortcut>),
    Short(lease::Redirect),
    Loopback(Option<Access>),
    #[cfg(all(target_os = "linux", feature = "native-lan"))]
    Lan(lan::Target),
    #[cfg(feature = "private-ingress")]
    Tailnet(tailnet::Target),
}

struct Entry {
    binding: Binding,
    id: Uuid,
    account: Uuid,
    reservation: Arc<Reservation>,
    limits: Arc<Limits>,
    // Retirement closes existing connections' admission. A previously
    // negotiated TLS connection can never see a reassigned route.
    _lifetime: watch::Sender<()>,
}

impl Entry {
    fn new(binding: Binding, id: Uuid, account: Uuid, limits: Arc<Limits>) -> Self {
        let (lifetime, stopped) = watch::channel(());
        Self {
            reservation: Arc::new(Reservation::for_binding(account, stopped, &binding)),
            binding,
            id,
            account,
            limits,
            _lifetime: lifetime,
        }
    }

    fn owned_by(&self, claim: &Claim) -> bool {
        self.id == claim.id
            && self.account == claim.account
            && claim.reservation.ptr_eq(&Arc::downgrade(&self.reservation))
    }
}

#[derive(Default)]
struct Names {
    retired: HashSet<String>,
    entries: HashMap<String, Arc<Entry>>,
    accounts: HashMap<Uuid, Arc<Limits>>,
}

impl Names {
    fn taken(&self, name: &str) -> bool {
        self.entries.contains_key(name) || self.retired.contains(name)
    }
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
        ensure!(
            hostname != shortcut::HOST && policy::valid_name(hostname),
            "invalid local hostname"
        );
        self.insert(hostname, account, id, streams, Binding::Loopback(purpose))
    }

    /// A loopback name that only redirects to another address of its owner.
    pub(crate) fn short(&self, hostname: &str, target: &Claim, streams: usize) -> Result<Claim> {
        ensure!(
            hostname != shortcut::HOST && policy::valid_name(hostname),
            "invalid local hostname"
        );
        let redirect = lease::Redirect::new(&target.name, None, || true);
        self.insert(
            hostname,
            target.account,
            target.id,
            streams,
            Binding::Short(redirect),
        )
    }

    fn insert(
        &self,
        hostname: &str,
        account: Uuid,
        id: Uuid,
        streams: usize,
        binding: Binding,
    ) -> Result<Claim> {
        ensure!(self.stopped.has_changed().is_ok(), "listener stopped");
        ensure!((1..=4096).contains(&streams), "invalid stream limit");
        let mut names = self.names.write().expect("route directory");
        let purpose = match &binding {
            Binding::Loopback(purpose) => *purpose,
            Binding::Short(_) => None,
            Binding::Shortcut(_) => anyhow::bail!("installation-only dashboard shortcut"),
            #[cfg(all(target_os = "linux", feature = "native-lan"))]
            Binding::Lan(_) => anyhow::bail!("LAN aliases require a current local reservation"),
            #[cfg(feature = "private-ingress")]
            Binding::Tailnet(target) => {
                target.check_unique(&names, hostname)?;
                Some(Access::Paired)
            }
        };
        ensure!(!names.taken(hostname), "duplicate or retired hostname");
        ensure!(!account.is_nil() && !id.is_nil(), "invalid reservation");
        ensure!(names.entries.len() < 65536, "name limit");
        ensure!(
            names.accounts.contains_key(&account) || names.accounts.len() < 1024,
            "enrollment limit"
        );
        let limits = names
            .accounts
            .entry(account)
            .or_insert_with(|| Arc::new(Limits::new(streams)))
            .clone();
        ensure!(
            limits.streams.limit() == streams,
            "account quota changed without policy reload"
        );
        let entry = Arc::new(Entry::new(binding, id, account, limits));
        if purpose == Some(Access::Dashboard) {
            let mut current = entry.limits.dashboard.current.write().expect("dashboard");
            ensure!(
                current
                    .as_ref()
                    .is_none_or(|(_, slot)| slot.upgrade().is_none_or(|r| r.current().is_none())),
                "active dashboard already reserved"
            );
            *current = Some((hostname.to_owned(), Arc::downgrade(&entry.reservation)));
        }
        let claim = Claim {
            purpose,
            name: hostname.into(),
            id,
            account,
            reservation: Arc::downgrade(&entry.reservation),
        };
        names.entries.insert(hostname.to_owned(), entry);
        Ok(claim)
    }

    pub(crate) fn streams_in_use(&self, account: Uuid) -> (usize, usize) {
        self.names
            .read()
            .expect("route directory")
            .accounts
            .get(&account)
            .map(|limits| (limits.streams.used(), limits.control_streams.used()))
            .unwrap_or_default()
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
        if !names
            .entries
            .get(&claim.name)
            .is_some_and(|entry| entry.owned_by(claim))
        {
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
    edge: Edge,
}

#[derive(Clone)]
struct Edge {
    tls: TlsAcceptor,
    routes: Registry,
    capacity: Arc<Semaphore>,
}

impl Listener {
    pub fn local(
        sockets: Vec<TcpListener>,
        certs: Arc<dyn rustls::server::ResolvesServerCert>,
        provider: Arc<rustls::crypto::CryptoProvider>,
    ) -> Result<(Self, Registry)> {
        let addresses = sockets
            .iter()
            .map(TcpListener::local_addr)
            .collect::<std::io::Result<Vec<_>>>()?;
        ensure!(
            addresses
                .iter()
                .all(|a| a.ip() == Ipv4Addr::LOCALHOST || a.ip() == Ipv6Addr::LOCALHOST),
            "local listener requires exact loopback addresses"
        );
        // Each connection keeps the port it arrived on. Redirects to the
        // dashboard use the address without a port when there is one.
        let first = addresses
            .first()
            .ok_or_else(|| anyhow::anyhow!("no sockets"))?
            .port();
        let port = if addresses.iter().any(|a| a.port() == 443) {
            443
        } else {
            first
        };
        let (edge, lifetime) = Edge::new(port, certs, provider)?;
        let routes = edge.routes.clone();
        Ok((
            Self {
                _lifetime: lifetime,
                sockets,
                edge,
            },
            routes,
        ))
    }

    pub fn with_header_deadline(mut self, deadline: Duration) -> Self {
        self.edge.routes.header_deadline = deadline;
        self
    }

    pub async fn run(self) -> std::io::Result<()> {
        let mut loops = JoinSet::new();
        for socket in self.sockets {
            loops.spawn(accept(socket, self.edge.clone()));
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

enum Source {
    Loopback(IpAddr, u16),
    #[cfg(all(target_os = "linux", feature = "native-lan"))]
    Lan(Ipv4Addr),
    #[cfg(feature = "private-ingress")]
    Tailnet(tailnet::Evidence),
}

impl Edge {
    fn new(
        port: u16,
        certs: Arc<dyn rustls::server::ResolvesServerCert>,
        provider: Arc<rustls::crypto::CryptoProvider>,
    ) -> Result<(Self, ServerLifetime)> {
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
        let lifetime = ServerLifetime {
            _sender: lifetime,
            names: routes.names.clone(),
        };
        Ok((
            Self {
                tls: TlsAcceptor::from(Arc::new(config)),
                routes,
                capacity: Arc::new(Semaphore::new(256)),
            },
            lifetime,
        ))
    }

    async fn serve(
        self,
        io: impl Transport + 'static,
        source: Source,
        global: OwnedSemaphorePermit,
    ) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let hello = tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), io);
        if let Ok(Ok(hello)) = tokio::time::timeout_at(deadline, hello).await {
            self.serve_app(hello, source, global, deadline).await;
        }
    }

    /// The device listener also has an exact, non-application control name.
    /// Dispatch that name before looking anything up in the app directory.
    async fn serve_app(
        self,
        hello: tokio_rustls::StartHandshake<impl Transport + 'static>,
        source: Source,
        global: OwnedSemaphorePermit,
        deadline: tokio::time::Instant,
    ) {
        let handshake = async {
            let name = hello.client_hello().server_name()?.to_ascii_lowercase();
            let entry = self.routes.entry(&name)?;
            let port = match &source {
                Source::Loopback(_, port) => *port,
                #[cfg(any(
                    feature = "private-ingress",
                    all(target_os = "linux", feature = "native-lan")
                ))]
                _ => self.routes.port,
            };
            let (name, peer, identity) = match (&entry.binding, source) {
                (
                    Binding::Loopback(_) | Binding::Short(_) | Binding::Shortcut(_),
                    Source::Loopback(ip, _),
                ) => (policy::Sni::local(name)?, ip, ip.to_string()),
                #[cfg(feature = "private-ingress")]
                (Binding::Tailnet(target), Source::Tailnet(evidence)) => {
                    // Require protocol negotiation on a private stream.
                    // rustls rejects an offer without a supported protocol.
                    hello.client_hello().alpn()?.next()?;
                    target.admit(name, evidence, &entry.reservation)?
                }
                #[cfg(all(target_os = "linux", feature = "native-lan"))]
                (Binding::Lan(target), Source::Lan(peer)) => {
                    hello.client_hello().alpn()?.next()?;
                    target.admit(name, peer, &entry.reservation)?
                }
                #[cfg(any(
                    feature = "private-ingress",
                    all(target_os = "linux", feature = "native-lan")
                ))]
                _ => return None,
            };
            let control = matches!(
                entry.binding,
                Binding::Loopback(Some(Access::Dashboard)) | Binding::Shortcut(_)
            );
            let private = !matches!(
                entry.binding,
                Binding::Loopback(_) | Binding::Short(_) | Binding::Shortcut(_)
            );
            let connections = if control {
                &entry.limits.control_connections
            } else if private {
                &entry.limits.private_connections
            } else {
                &entry.limits.connections
            };
            let user = connections.clone().try_acquire_owned().ok()?;
            let retired = private.then(|| entry._lifetime.subscribe());
            let stream = hello.into_stream(self.tls.config().clone()).await.ok()?;
            if !self
                .routes
                .entry(name.as_str())
                .is_some_and(|current| Arc::ptr_eq(&entry, &current))
            {
                return None;
            }
            let conn = Arc::new(forward::Connection {
                name,
                port,
                peer,
                identity,
                dashboard: matches!(entry.binding, Binding::Loopback(Some(Access::Local)))
                    .then(|| entry.limits.dashboard.clone()),
                reservation: entry.reservation.clone(),
                streams: if control {
                    entry.limits.control_streams.clone()
                } else {
                    entry.limits.streams.clone()
                },
                pool: Default::default(),
                _permits: vec![global, user],
                header_deadline: self.routes.header_deadline,
            });
            Some((conn, stream, retired))
        };
        let Ok(Some((conn, stream, retired))) = tokio::time::timeout_at(deadline, handshake).await
        else {
            return;
        };
        let serve = async move {
            if stream.get_ref().1.alpn_protocol() == Some(b"h2") {
                http2::serve(stream, conn).await
            } else {
                http1::serve(stream, conn).await
            }
        };
        // Cancellation of a lease drains admitted work. Retirement of a
        // private name must also close idle, unapproved TLS connections.
        if let Some(mut retired) = retired {
            tokio::select! {
                biased;
                _ = retired.changed() => {},
                _ = serve => {},
            }
        } else {
            serve.await
        }
    }
}

async fn accept(socket: TcpListener, edge: Edge) -> std::io::Result<()> {
    let port = socket.local_addr()?.port();
    let mut tasks = JoinSet::new();
    loop {
        while tasks.try_join_next().is_some() {}
        let (tcp, peer) = socket.accept().await?;
        let Ok(global) = edge.capacity.clone().try_acquire_owned() else {
            continue;
        };
        let edge = edge.clone();
        tasks.spawn(async move {
            let _ = tcp.set_nodelay(true);
            edge.serve(tcp, Source::Loopback(peer.ip(), port), global)
                .await
        });
    }
}
