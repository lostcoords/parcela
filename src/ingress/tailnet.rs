//! Private device ingress. No socket or external name is bound on the host.
//! The trusted adapter supplies the enrolled device and the original,
//! verified stream metadata. No account, project or HTTP input reaches here.
pub(crate) mod dns;
mod reviews;
pub(in crate::ingress) use reviews::PrivateClaim;
#[cfg(test)]
pub(crate) use reviews::TestOperator;
pub use reviews::{Coverage, CoverageLease, Reviewer, Reviews};

use super::{
    Binding, Claim, Edge, Entry, Names, Reservation, ServerLifetime, Source, issuer,
    lease::Redirect, policy,
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    num::NonZeroU64,
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};
use uuid::Uuid;

pub enum Naming {
    Services,
    /// Exact, non-overlapping zones keyed by the enrolled account.
    Domains(HashMap<Uuid, String>),
}

pub struct Device {
    pub tailnet: String,
    pub fqdn: String,
    pub ips: Vec<IpAddr>,
}

/// The adapter generates a fresh publication on every Service activation.
pub struct Service {
    pub publication: NonZeroU64,
    pub ips: Vec<IpAddr>,
}

pub struct Peer {
    tailnet: String,
    node: String,
    user: NonZeroU64,
    incarnation: NonZeroU64,
    control_only: bool,
    listener: Arc<AtomicU64>,
    generation: u64,
}

impl Peer {
    /// Apply the restriction carried separately from the encrypted stream
    /// by the adapter. This never grants dashboard authority.
    pub fn control_only(&mut self) {
        self.control_only = true;
    }

    pub fn node(&self) -> &str {
        &self.node
    }

    pub fn user(&self) -> u64 {
        self.user.get()
    }

    /// One continuously verified connection of this device.
    pub fn identity(&self) -> String {
        format!(
            "tsnet/{}/{}/{}/{}",
            self.tailnet, self.node, self.user, self.incarnation
        )
    }

    /// The device and user Tailscale verified, across reconnections. App
    /// visitors keep their approval when a laptop sleeps.
    pub fn device(&self) -> String {
        device(&self.tailnet, &self.node, self.user.get())
    }
}

pub(crate) fn device(tailnet: &str, node: &str, user: u64) -> String {
    format!("tsnet/{tailnet}/{node}/{user}")
}

pub struct Evidence {
    pub peer: Peer,
    pub source: SocketAddr,
    pub destination: SocketAddr,
    /// None for a connection received on the embedded device itself.
    pub service: Option<(NonZeroU64, String)>,
}

pub struct Listener {
    _lifetime: ServerLifetime,
    edge: Edge,
    device: Device,
    naming: Naming,
    ordinary: Pool,
    reserved: Pool,
    dashboards: Arc<Pool>,
    reviews: Option<Reviews>,
    generation: Arc<AtomicU64>,
}

struct Occupant {
    node: String,
    user: NonZeroU64,
}

// The future holds the only strong reference. Cancelled handshakes and
// disconnected clients release their slots even if never polled. The table
// never exceeds the pool size or retains an inactive peer's identity.
struct Pool {
    total: usize,
    per_node: usize,
    per_user: usize,
    active: Mutex<Vec<Weak<Occupant>>>,
}

impl Pool {
    fn new(total: usize, per_node: usize, per_user: usize) -> Self {
        Self {
            total,
            per_node,
            per_user,
            active: Mutex::default(),
        }
    }

    fn take(&self, peer: &Peer) -> Result<Arc<Occupant>> {
        let mut slots = self.active.lock().expect("private connections");
        let (mut nodes, mut users) = (0, 0);
        slots.retain(|slot| {
            let Some(active) = slot.upgrade() else {
                return false;
            };
            nodes += usize::from(active.node == peer.node);
            users += usize::from(active.user == peer.user);
            true
        });
        ensure!(
            slots.len() < self.total && nodes < self.per_node && users < self.per_user,
            "private connection limit"
        );
        let occupant = Arc::new(Occupant {
            node: peer.node.clone(),
            user: peer.user,
        });
        slots.push(Arc::downgrade(&occupant));
        Ok(occupant)
    }
}

fn valid_id(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn virtual_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]),
        IpAddr::V6(v6) => v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

fn valid_ips(ips: &[IpAddr]) -> bool {
    matches!(ips, [_] | [IpAddr::V4(_), IpAddr::V6(_)]) && ips.iter().copied().all(virtual_ip)
}

fn device_zone(fqdn: &str) -> Option<&str> {
    let (_, zone) = fqdn.split_once('.')?;
    let tailnet = zone.strip_suffix(".ts.net")?;
    (!tailnet.contains('.')).then_some(zone)
}

fn validate_zones(zones: &HashMap<Uuid, String>) -> Result<()> {
    ensure!(zones.len() <= 1024, "invalid number of account zones");
    for (account, zone) in zones {
        ensure!(
            !account.is_nil()
                && issuer::external_name(zone)
                && zone != "ts.net"
                && !zone.ends_with(".ts.net"),
            "invalid account zone"
        );
        let suffix = format!(".{zone}");
        ensure!(
            !zones.iter().any(|(other, name)| {
                other != account && (name == zone || name.ends_with(&suffix))
            }),
            "overlapping account zones"
        );
    }
    Ok(())
}

impl Listener {
    pub fn new(
        device: Device,
        naming: Naming,
        certs: Arc<dyn rustls::server::ResolvesServerCert>,
        provider: Arc<rustls::crypto::CryptoProvider>,
    ) -> Result<Self> {
        ensure!(
            valid_id(&device.tailnet)
                && issuer::external_name(&device.fqdn)
                && device_zone(&device.fqdn).is_some()
                && valid_ips(&device.ips),
            "invalid embedded device"
        );
        if let Naming::Domains(zones) = &naming {
            validate_zones(zones)?;
        }
        let (mut edge, lifetime) = Edge::new(443, certs, provider)?;
        // Match the adapter's pre-SNI budgets. After SNI only application
        // connections use the app edge's semaphore.
        edge.capacity = Arc::new(tokio::sync::Semaphore::new(96));
        Ok(Self {
            _lifetime: lifetime,
            edge,
            device,
            naming,
            ordinary: Pool::new(112, 24, 32),
            reserved: Pool::new(16, 4, 6),
            dashboards: Arc::new(Pool::new(24, 6, 8)),
            reviews: None,
            generation: Arc::default(),
        })
    }

    pub fn peer(&self, node: &str, user: u64, incarnation: NonZeroU64) -> Result<Peer> {
        ensure!(valid_id(node), "invalid peer node");
        Ok(Peer {
            tailnet: self.device.tailnet.clone(),
            node: node.into(),
            user: NonZeroU64::new(user).context("invalid peer user")?,
            incarnation,
            control_only: false,
            listener: self.generation.clone(),
            generation: self.generation.load(Ordering::Acquire),
        })
    }

    /// Never hand the underlying registry to an account. Every binding on
    /// this listener requires browser admission, even on a permitted network.
    pub fn reserve(
        &self,
        name: &str,
        account: Uuid,
        id: Uuid,
        streams: usize,
        service: Option<Service>,
    ) -> Result<Claim> {
        let target = self.target(name, account, service)?;
        self.edge
            .routes
            .insert(name, account, id, streams, Binding::Tailnet(target))
    }

    fn target(&self, name: &str, account: Uuid, service: Option<Service>) -> Result<Target> {
        ensure!(
            issuer::external_name(name) && name != self.device.fqdn,
            "invalid app hostname"
        );
        let (label, zone) = name.split_once('.').context("missing zone")?;
        let destination = match (&self.naming, service) {
            (Naming::Services, Some(s)) => {
                let suffix = label.strip_prefix("app-").context("invalid Service name")?;
                ensure!(
                    suffix.len() == 10
                        && suffix
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
                        && device_zone(&self.device.fqdn) == Some(zone)
                        && valid_ips(&s.ips)
                        && !s.ips.iter().any(|ip| self.device.ips.contains(ip)),
                    "invalid Service binding"
                );
                Destination::Service(s)
            }
            (Naming::Domains(zones), None) => {
                ensure!(
                    zones.get(&account).is_some_and(|z| z == zone),
                    "unassigned account zone"
                );
                Destination::Device(self.device.ips.clone())
            }
            _ => anyhow::bail!("wrong naming policy"),
        };
        Ok(Target {
            destination,
            original: None,
            generation: 0,
            redirect: None,
        })
    }

    pub fn retire(&self, claim: &Claim) -> bool {
        self.edge.routes.retire(claim)
    }

    /// The hostname and approved VIPs stay reserved to the same owner.
    /// Only the embedded device's monotonically increasing activation ID
    /// changes. An old handle or TLS connection cannot use the new slot.
    pub fn reactivate_service(&self, claim: &Claim, verified: Service) -> Result<Claim> {
        let mut names = self.edge.routes.names.write().expect("route directory");
        let old = names
            .entries
            .get(&claim.name)
            .filter(|entry| entry.owned_by(claim))
            .context("retired binding")?;
        let Binding::Tailnet(Target {
            destination: Destination::Service(previous),
            original: None,
            ..
        }) = &old.binding
        else {
            anyhow::bail!("expected Service binding");
        };
        ensure!(
            previous.ips == verified.ips && previous.publication < verified.publication,
            "changed VIPs or stale Service activation"
        );
        ensure!(
            old.reservation.current().is_none(),
            "Service still published"
        );
        let target = self.target(&claim.name, old.account, Some(verified))?;
        target.check_unique(&names, &claim.name)?;
        let next = Arc::new(Entry::new(
            Binding::Tailnet(target),
            old.id,
            old.account,
            old.limits.clone(),
        ));
        let updated = Claim {
            reservation: Arc::downgrade(&next.reservation),
            ..claim.clone()
        };
        old._lifetime.send_replace(());
        names.entries.insert(claim.name.clone(), next);
        Ok(updated)
    }

    /// Bound queued handshakes before spawning work. Only an adapter-owned
    /// connected socket pair carries TLS. Never listen on a host address.
    pub fn accept(
        &self,
        tls: UnixStream,
        evidence: Evidence,
    ) -> Result<impl Future<Output = ()> + Send + 'static + use<>> {
        ensure!(!evidence.peer.control_only, "dashboard capacity only");
        let (stream, slot) = self.stream(tls, &evidence)?;
        let edge = self.edge.clone();
        let app = edge.capacity.clone().try_acquire_owned()?;
        Ok(async move {
            let _slot = slot;
            edge.serve(stream, Source::Tailnet(evidence), app).await;
        })
    }

    fn stream(
        &self,
        tls: UnixStream,
        evidence: &Evidence,
    ) -> Result<(tokio::net::UnixStream, Arc<Occupant>)> {
        ensure!(
            Arc::ptr_eq(&evidence.peer.listener, &self.generation)
                && evidence.peer.tailnet == self.device.tailnet
                && evidence.source.port() != 0
                && virtual_ip(evidence.source.ip())
                && evidence.source == SocketAddr::new(evidence.source.ip(), evidence.source.port())
                && evidence.destination == SocketAddr::new(evidence.destination.ip(), 443),
            "invalid stream evidence"
        );
        let slot = if evidence.peer.control_only {
            self.reserved.take(&evidence.peer)?
        } else {
            self.ordinary.take(&evidence.peer)?
        };
        tls.set_nonblocking(true)?;
        let stream = tokio::net::UnixStream::from_std(tls)?;
        Ok((stream, slot))
    }

    /// The dashboard shares the device listener with operator zones. Its
    /// encrypted bytes must never enter the application forwarding path.
    /// The trusted callback captures the independently verified peer and
    /// checks authority and enrollment on each HTTP request. A Service can
    /// never reach this callback, even using the device SNI.
    pub fn accept_device<F, R>(
        &self,
        tls: UnixStream,
        evidence: Evidence,
        dashboard: F,
    ) -> Result<impl Future<Output = ()> + Send + 'static + use<F, R>>
    where
        F: FnOnce(super::Channel, bool) -> R + Send + 'static,
        R: Future<Output = ()> + Send + 'static,
    {
        self.device_stream(tls, evidence, dashboard, None)
    }

    fn device_stream<F, R>(
        &self,
        tls: UnixStream,
        evidence: Evidence,
        dashboard: F,
        review: Option<reviews::Control>,
    ) -> Result<impl Future<Output = ()> + Send + 'static + use<F, R>>
    where
        F: FnOnce(super::Channel, bool) -> R + Send + 'static,
        R: Future<Output = ()> + Send + 'static,
    {
        use tokio::time::{Duration, Instant, timeout_at};
        ensure!(
            evidence.service.is_none() && self.device.ips.contains(&evidence.destination.ip()),
            "not a verified device listener"
        );
        let (stream, slot) = self.stream(tls, &evidence)?;
        let edge = self.edge.clone();
        let control = self.device.fqdn.clone();
        let dashboards = self.dashboards.clone();
        let reviews = self.reviews.clone();
        Ok(async move {
            let _slot = slot;
            let deadline = Instant::now() + Duration::from_secs(5);
            let hello =
                tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), stream);
            let Ok(Ok(hello)) = timeout_at(deadline, hello).await else {
                return;
            };
            let client = hello.client_hello();
            let Some(name) = client.server_name() else {
                return;
            };
            let (site, _permit) = if name.eq_ignore_ascii_case(&control) {
                let Ok(permit) = dashboards.take(&evidence.peer) else {
                    return;
                };
                (None, permit)
            } else {
                if evidence.peer.control_only {
                    return;
                }
                let Some(site) = reviews.filter(|s| name.eq_ignore_ascii_case(s.control())) else {
                    let Ok(app) = edge.capacity.clone().try_acquire_owned() else {
                        return;
                    };
                    return edge
                        .serve_app(hello, Source::Tailnet(evidence), app, deadline)
                        .await;
                };
                let Some(((reviewer, permit), handle)) = site.admit(&evidence.peer).zip(review)
                else {
                    return;
                };
                (Some((reviewer, handle)), permit)
            };
            if client.alpn().and_then(|mut a| a.next()).is_none() {
                return;
            }
            let tls = hello.into_stream(edge.tls.config().clone());
            let Ok(Ok(stream)) = timeout_at(deadline, tls).await else {
                return;
            };
            let http2 = stream.get_ref().1.alpn_protocol() == Some(b"h2");
            let mut stopped = edge.routes.stopped.clone();
            tokio::select! {
                biased;
                _ = stopped.changed() => {},
                _ = async move {
                    match site {
                        Some((reviewer, handle)) => handle(reviewer, Box::new(stream), http2).await,
                        None => dashboard(Box::new(stream), http2).await,
                    }
                } => {},
            }
        })
    }
}

/// Pin the live local publication before any SDK or certificate work. A
/// replacement on the same durable name can never satisfy this capability.
#[cfg(any(test, all(target_os = "linux", feature = "native-tailnet")))]
pub(crate) struct App {
    account: Uuid,
    binding: Uuid,
    limits: Arc<super::Limits>,
    original: super::lease::Route,
}

#[cfg(any(test, all(target_os = "linux", feature = "native-tailnet")))]
impl App {
    pub(crate) fn pin(
        registry: &super::Registry,
        claim: &Claim,
        account: Uuid,
        binding: Uuid,
    ) -> Result<Self> {
        let entry = registry
            .entry(&claim.name)
            .filter(|e| e.owned_by(claim) && e.account == account && e.id == binding)
            .context("binding_changed")?;
        ensure!(
            matches!(entry.binding, Binding::Loopback(Some(super::Access::Local))),
            "expected a local app"
        );
        let original = entry
            .reservation
            .current()
            .filter(|r| !r.dashboard && r.grants.is_none())
            .context("local_app_unavailable")?;
        Ok(Self {
            account,
            binding,
            limits: entry.limits.clone(),
            original,
        })
    }

    pub(crate) fn live(&self) -> bool {
        self.original.active()
    }
}

#[cfg(any(test, all(target_os = "linux", feature = "native-tailnet")))]
impl Listener {
    pub(crate) fn alias(&self, name: &str, app: &App, service: Option<Service>) -> Result<Claim> {
        self.reserve_alias(name, app, service, None)
    }

    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    pub(crate) fn short_redirect(
        &self,
        name: &str,
        app: &App,
        canonical: &Claim,
        ready: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Claim> {
        ensure!(
            canonical.id == app.binding && canonical.account == app.account,
            "wrong alias target"
        );
        let destination = canonical.reservation.clone();
        let redirect = Redirect::new(&canonical.name, None, move || {
            ready()
                && destination
                    .upgrade()
                    .and_then(|slot| slot.current())
                    .is_some_and(|route| route.grants.is_some())
        });
        self.reserve_alias(name, app, None, Some(redirect))
    }

    /// Sends a browser from the owner's zone to the paired dashboard. It is
    /// no sign-in. The dashboard still checks the device and its pairing.
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    pub(crate) fn dashboard_redirect(
        &self,
        name: &str,
        owner: Uuid,
        ready: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Claim> {
        let mut target = self.target(name, owner, None)?;
        let mut names = self.edge.routes.names.write().expect("private routes");
        ensure!(!names.taken(name), "name_conflict");
        target.generation = self.generation.fetch_add(1, Ordering::Release) + 1;
        target.redirect = Some(Redirect::new(&self.device.fqdn, Some("/#dashboard"), ready));
        let id = Uuid::new_v4();
        let entry = Arc::new(Entry::new(
            Binding::Tailnet(target),
            id,
            owner,
            Arc::new(super::Limits::new(4)),
        ));
        let claim = Claim {
            name: name.into(),
            account: owner,
            id,
            purpose: None,
            reservation: Arc::downgrade(&entry.reservation),
        };
        names.entries.insert(name.into(), entry);
        Ok(claim)
    }

    fn reserve_alias(
        &self,
        name: &str,
        app: &App,
        service: Option<Service>,
        redirect: Option<Redirect>,
    ) -> Result<Claim> {
        let mut target = self.target(name, app.account, service)?;
        ensure!(app.live(), "binding_changed");
        let mut names = self.edge.routes.names.write().expect("private routes");
        ensure!(
            !names.entries.contains_key(name) && !names.retired.contains(name),
            "name_conflict"
        );
        target.check_unique(&names, name)?;
        // Domain connections carry no Service ID. Pin the generation seen
        // at accept so a delayed ClientHello cannot reach a later alias.
        target.generation = self.generation.fetch_add(1, Ordering::Release) + 1;
        target.original = Some(Box::new(app.original.clone()));
        target.redirect = redirect;
        let entry = Arc::new(Entry::new(
            Binding::Tailnet(target),
            app.binding,
            app.account,
            app.limits.clone(),
        ));
        let alias = Claim {
            name: name.into(),
            account: app.account,
            id: app.binding,
            purpose: Some(super::Access::Paired),
            reservation: Arc::downgrade(&entry.reservation),
        };
        names.entries.insert(name.into(), entry);
        Ok(alias)
    }

    pub(crate) fn release(&self, alias: &Claim) {
        // The durable reservation remains in the machine directory.
        self.edge.routes.forget_durable(alias);
    }
}

enum Destination {
    Device(Vec<IpAddr>),
    Service(Service),
    Preview { ips: Vec<IpAddr>, peer: String },
}

pub(super) struct Target {
    destination: Destination,
    original: Option<Box<super::lease::Route>>,
    generation: u64,
    pub(super) redirect: Option<Redirect>,
}

impl Target {
    pub(super) fn original(&self) -> Option<&super::lease::Route> {
        self.original.as_deref()
    }

    pub(super) fn check_unique(&self, names: &Names, hostname: &str) -> Result<()> {
        if let Destination::Service(service) = &self.destination {
            for (name, entry) in &names.entries {
                if name != hostname
                    && let Binding::Tailnet(Self {
                        destination: Destination::Service(other),
                        ..
                    }) = &entry.binding
                {
                    ensure!(
                        service.publication != other.publication
                            && !service.ips.iter().any(|ip| other.ips.contains(ip)),
                        "conflicting Service binding"
                    );
                }
            }
        }
        Ok(())
    }

    pub(super) fn admit(
        &self,
        name: String,
        evidence: Evidence,
        reservation: &Reservation,
    ) -> Option<(policy::Sni, IpAddr, String)> {
        let dst = evidence.destination.ip();
        if evidence.peer.generation < self.generation
            || self.original().is_some_and(|r| !r.active())
        {
            return None;
        }
        match (&self.destination, evidence.service) {
            (Destination::Device(ips), None) if ips.contains(&dst) => {}
            (Destination::Preview { ips, peer }, None)
                if ips.contains(&dst) && *peer == evidence.peer.identity() => {}
            (Destination::Service(s), Some((id, fqdn)))
                if id == s.publication && fqdn == name && s.ips.contains(&dst) => {}
            _ => return None,
        }
        if let Some(redirect) = &self.redirect {
            if !redirect.live() {
                return None;
            }
        } else {
            let grants = reservation.current()?.grants?;
            if grants.is_preview() != matches!(self.destination, Destination::Preview { .. }) {
                return None;
            }
        }
        Some((
            policy::Sni::private(name)?,
            evidence.source.ip(),
            // A preview stays with the exact connection that was reviewed.
            if matches!(self.destination, Destination::Preview { .. }) {
                evidence.peer.identity()
            } else {
                evidence.peer.device()
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    mod review;
    use super::*;
    use crate::ingress::{Access, Publication};
    use std::net::SocketAddrV4;

    const DEVICE: &str = "parcela-abcdefghij234567.tail-test.ts.net";
    const FIRST: &str = "app-abcdef2345.tail-test.ts.net";
    const SECOND: &str = "app-uvwxyz4567.tail-test.ts.net";

    fn listener(naming: Naming) -> Result<Listener> {
        Listener::new(
            Device {
                tailnet: "private".into(),
                fqdn: DEVICE.into(),
                ips: vec!["100.64.0.1".parse()?],
            },
            naming,
            Arc::new(rustls::server::ResolvesServerCertUsingSni::new()),
            Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
        )
    }

    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    #[test]
    fn short_name_redirect_is_only_live_with_its_original_publication() -> Result<()> {
        let (edge, _lifetime) = Edge::new(
            1443,
            Arc::new(rustls::server::ResolvesServerCertUsingSni::new()),
            Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
        )?;
        let local = edge.routes;
        let owner = Uuid::new_v4();
        let binding = Uuid::new_v4();
        let claim = local.reserve_for("store.localhost", owner, binding, 1, Some(Access::Local))?;
        let backend = Arc::new("127.0.0.1:1".parse::<SocketAddrV4>()?);
        let publication = Publication {
            run: 1,
            revision: 1,
        };
        let _local = claim.bind(publication, backend.clone(), Access::Local)?;
        let app = App::pin(&local, &claim, owner, binding)?;
        let listener = listener(Naming::Domains(HashMap::from([(
            owner,
            "dev.example".into(),
        )])))?;
        let canonical = listener.alias("store-abcdefghij.dev.example", &app, None)?;
        let alias =
            listener.short_redirect("store.dev.example", &app, &canonical, Arc::new(|| true))?;
        let entry = listener.edge.routes.entry("store.dev.example").unwrap();
        let redirect = entry.reservation.redirect.as_ref().unwrap();
        let path = "/a?q=1".parse()?;
        assert!(redirect.location(&path, 443).is_none());
        assert!(
            alias
                .bind(publication, backend.clone(), Access::Paired)
                .is_err()
        );
        let lease = canonical.bind(publication, backend.clone(), Access::Paired)?;
        assert_eq!(
            redirect.location(&path, 443).unwrap(),
            "https://store-abcdefghij.dev.example/a?q=1"
        );
        drop(lease);
        listener.release(&canonical);
        assert!(redirect.location(&path, 443).is_none());
        let replacement = listener.alias("store-abcdefghij.dev.example", &app, None)?;
        let _replacement = replacement.bind(publication, backend, Access::Paired)?;
        assert!(redirect.location(&path, 443).is_none());
        Ok(())
    }

    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    #[test]
    fn the_zone_entrance_only_leads_to_this_devices_dashboard() -> Result<()> {
        use std::sync::atomic::AtomicBool;
        let owner = Uuid::new_v4();
        let zones = HashMap::from([(owner, "dev.example".into())]);
        let listener = listener(Naming::Domains(zones))?;
        let ready = Arc::new(AtomicBool::new(true));
        let live = ready.clone();
        let open = |name: &str, owner| {
            let live = live.clone();
            listener.dashboard_redirect(name, owner, move || live.load(Ordering::Relaxed))
        };
        assert!(open("parcela.dev.example", Uuid::new_v4()).is_err());
        assert!(open("parcela.other.example", owner).is_err());
        let claim = open("parcela.dev.example", owner)?;
        assert!(open("parcela.dev.example", owner).is_err());
        let entry = listener.edge.routes.entry("parcela.dev.example").unwrap();
        let redirect = entry.reservation.redirect.as_ref().unwrap();
        let path = "/take?me=elsewhere".parse()?;
        assert_eq!(
            redirect.location(&path, 443).unwrap(),
            format!("https://{DEVICE}/#dashboard")
        );
        ready.store(false, Ordering::Relaxed);
        assert!(redirect.location(&path, 443).is_none());
        listener.release(&claim);
        open("parcela.dev.example", owner)?;
        Ok(())
    }

    fn service(id: u64, ip: &str) -> Option<Service> {
        Some(Service {
            publication: NonZeroU64::new(id).unwrap(),
            ips: vec![ip.parse().unwrap()],
        })
    }

    #[tokio::test(start_paused = true)]
    async fn aliases_pin_one_local_publication_and_share_its_limits() -> Result<()> {
        check_alias("one.dev.example", None).await
    }

    #[tokio::test(start_paused = true)]
    async fn service_aliases_pin_the_vip_and_local_publication() -> Result<()> {
        check_alias(FIRST, Some("100.64.0.2")).await
    }

    async fn check_alias(name: &str, vip: Option<&str>) -> Result<()> {
        use crate::ingress::grant::COOKIE;
        use hyper::{HeaderMap, StatusCode, header};
        use std::time::Duration;

        let account = Uuid::new_v4();
        let binding = Uuid::new_v4();
        let (local, _lifetime) = Edge::new(
            1443,
            Arc::new(rustls::server::ResolvesServerCertUsingSni::new()),
            Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
        )?;
        let local = local.routes;
        let app_name = "one.localhost";
        let claim = local.reserve_for(app_name, account, binding, 1, Some(Access::Local))?;
        assert!(App::pin(&local, &claim, account, binding).is_err());
        let backend = Arc::new("127.0.0.1:1".parse::<SocketAddrV4>()?);
        let first = Publication {
            run: 1,
            revision: 1,
        };
        let lease = claim.bind(first, backend.clone(), Access::Local)?;
        assert!(App::pin(&local, &claim, Uuid::new_v4(), binding).is_err());
        assert!(App::pin(&local, &claim, account, Uuid::new_v4()).is_err());
        let app = App::pin(&local, &claim, account, binding)?;
        let apps = listener(match vip {
            Some(_) => Naming::Services,
            None => Naming::Domains(HashMap::from([(account, "dev.example".into())])),
        })?;
        let advertised = |id| vip.and_then(|ip| service(id, ip));
        let alias = apps.alias(name, &app, advertised(1))?;
        assert!(apps.alias(name, &app, advertised(2)).is_err());
        let replacement = Publication {
            run: 2,
            revision: 1,
        };
        assert!(
            alias
                .bind(replacement, backend.clone(), Access::Paired)
                .is_err()
        );
        assert!(alias.bind(first, backend.clone(), Access::Local).is_err());
        let paired = alias.bind(first, backend.clone(), Access::Paired)?;
        let private = apps.edge.routes.entry(name).unwrap();
        let evidence = |id| -> Result<Evidence> {
            Ok(Evidence {
                peer: apps.peer("visitor", 1, NonZeroU64::new(1).unwrap())?,
                source: "100.64.0.9:5000".parse()?,
                destination: SocketAddr::new(vip.unwrap_or("100.64.0.1").parse()?, 443),
                service: vip.map(|_| (NonZeroU64::new(id).unwrap(), name.into())),
            })
        };
        let admit = |entry: &Entry, incoming| {
            let Binding::Tailnet(target) = &entry.binding else {
                unreachable!()
            };
            target
                .admit(name.into(), incoming, &entry.reservation)
                .is_some()
        };
        assert!(admit(&private, evidence(1)?));
        if vip.is_some() {
            let mut wrong_vip = evidence(1)?;
            wrong_vip.destination = "100.64.0.3:443".parse()?;
            assert!(!admit(&private, wrong_vip));
            assert!(apps.alias(SECOND, &app, advertised(2)).is_err());
        }

        let peer = evidence(1)?.peer.identity();
        let token = "x".repeat(32);
        let _grant = paired.approve(&peer, &token, Duration::from_secs(60))?;
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, format!("{COOKIE}={token}").parse()?);
        let enter = |entry: &Entry| {
            entry.reservation.current().unwrap().enter(
                &headers,
                &peer,
                entry.limits.streams.clone(),
            )
        };
        let operation = enter(&private).unwrap();
        let local_app = local.entry(app_name).unwrap();
        assert_eq!(enter(&local_app).err(), Some(StatusCode::TOO_MANY_REQUESTS));
        local.quota(account, 2);
        let local_operation = enter(&local_app).unwrap();
        assert_eq!(local.streams_in_use(account), (2, 0));
        assert_eq!(enter(&private).err(), Some(StatusCode::TOO_MANY_REQUESTS));

        // Even a matching Service activation cannot authorize a stream
        // accepted before the new alias was installed.
        let delayed = evidence(2)?;
        apps.release(&alias);
        tokio::time::timeout(Duration::from_secs(1), operation.revoked()).await?;
        assert!(!admit(&private, evidence(1)?));
        assert!(local_operation.active());
        assert_eq!(local.streams_in_use(account), (2, 0));
        drop((operation, local_operation));
        assert_eq!(local.streams_in_use(account), (0, 0));

        let next = apps.alias(name, &app, advertised(2))?;
        let _paired = next.bind(first, backend.clone(), Access::Paired)?;
        apps.release(&alias);
        let current = apps.edge.routes.entry(name).unwrap();
        assert!(!admit(&current, delayed));
        assert!(admit(&current, evidence(2)?));
        assert_eq!(enter(&current).err(), Some(StatusCode::FORBIDDEN));
        if vip.is_some() {
            assert!(!admit(&current, evidence(1)?));
        }

        lease.withdraw().await?;
        let _replacement = claim.bind(replacement, backend.clone(), Access::Local)?;
        assert!(!app.live());
        assert!(!admit(&current, evidence(2)?));
        apps.release(&next);
        assert!(apps.alias(name, &app, advertised(3)).is_err());

        let fresh = App::pin(&local, &claim, account, binding)?;
        let alias = apps.alias(name, &fresh, advertised(3))?;
        assert!(alias.bind(first, backend.clone(), Access::Paired).is_err());
        let paired = alias.bind(replacement, backend.clone(), Access::Paired)?;
        let current = apps.edge.routes.entry(name).unwrap();
        assert!(admit(&current, evidence(3)?));
        assert_eq!(enter(&current).err(), Some(StatusCode::FORBIDDEN));
        paired.withdraw().await?;
        assert!(!admit(&current, evidence(3)?));
        let restarted = Publication {
            revision: 2,
            ..replacement
        };
        assert!(alias.bind(restarted, backend, Access::Paired).is_err());
        if let Some(service) = advertised(4) {
            assert!(apps.reactivate_service(&alias, service).is_err());
        }
        apps.release(&alias);
        assert!(fresh.live());
        Ok(())
    }

    #[tokio::test]
    async fn incomplete_tls_is_bounded_while_control_keeps_capacity() -> Result<()> {
        let listener = listener(Naming::Services)?;
        let evidence = |node: &str, user, epoch| -> Result<Evidence> {
            Ok(Evidence {
                peer: listener.peer(node, user, NonZeroU64::new(epoch).unwrap())?,
                source: "100.64.0.2:41237".parse()?,
                destination: "100.64.0.1:443".parse()?,
                service: None,
            })
        };
        let app = |node: &str, user, epoch| {
            listener.accept(UnixStream::pair()?.0, evidence(node, user, epoch)?)
        };
        // Unpolled futures still own permits. Neither changing incarnation
        // nor alternating between two nodes of one user bypasses the cap.
        let mut apps = Vec::new();
        for i in 1..=24 {
            apps.push(app("first", 1, i)?);
        }
        assert!(app("first", 2, 25).is_err());
        for _ in 0..8 {
            apps.push(app("second", 1, 26)?);
        }
        assert!(app("third", 1, 27).is_err());
        for i in 0..64 {
            apps.push(app(&format!("other-{i}"), 10 + i, 1)?);
        }
        assert!(app("another", 100, 1).is_err());
        let device = |e| listener.accept_device(UnixStream::pair()?.0, e, |_, _| async {});
        let mut waiting = Vec::new();
        for i in 0..16 {
            waiting.push(device(evidence("fourth", 4, i + 1)?)?);
        }
        assert!(device(evidence("owner", 5, 1)?).is_err());
        let owner = || -> Result<Evidence> {
            let mut e = evidence("owner", 5, 1)?;
            e.peer.control_only();
            Ok(e)
        };
        assert!(listener.accept(UnixStream::pair()?.0, owner()?).is_err());
        for _ in 0..4 {
            waiting.push(device(owner()?)?);
        }
        assert!(device(owner()?).is_err());
        drop(waiting);
        drop(apps);
        drop(app("first", 1, 27)?);
        drop(device(owner()?)?);
        Ok(())
    }

    #[test]
    fn dashboard_tls_limits_cover_reconnects_and_multiple_nodes() -> Result<()> {
        let listener = listener(Naming::Services)?;
        let take = |node: &str, user, epoch| {
            let peer = listener.peer(node, user, NonZeroU64::new(epoch).unwrap())?;
            listener.dashboards.take(&peer)
        };
        let mut held = Vec::new();
        for epoch in 1..=6 {
            held.push(take("first", 1, epoch)?);
        }
        assert!(take("first", 2, 7).is_err());
        held.push(take("second", 1, 8)?);
        held.push(take("second", 1, 9)?);
        assert!(take("third", 1, 10).is_err());
        for i in 0..16 {
            held.push(take(&format!("other-{i}"), i + 10, 1)?);
        }
        assert!(take("next", 50, 1).is_err());
        drop(held);
        drop(take("first", 1, 2)?);
        Ok(())
    }

    #[tokio::test]
    async fn dashboard_requires_exact_device_destination_sni_and_alpn() -> Result<()> {
        use rustls::{
            ClientConfig, RootCertStore,
            pki_types::{PrivatePkcs8KeyDer, ServerName},
            server::ResolvesServerCertUsingSni,
            sign::CertifiedKey,
        };
        use tokio::{io::AsyncWriteExt, sync::oneshot};
        use tokio_rustls::TlsConnector;

        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        const APP: &str = "app.dev.example";
        let bundle = rcgen::generate_simple_self_signed(vec![DEVICE.into(), APP.into()])?;
        let mut roots = RootCertStore::empty();
        roots.add(bundle.cert.der().clone())?;
        let mut certs = ResolvesServerCertUsingSni::new();
        let cert = CertifiedKey::from_der(
            vec![bundle.cert.der().clone()],
            PrivatePkcs8KeyDer::from(bundle.signing_key.serialize_der()).into(),
            &provider,
        )?;
        certs.add(DEVICE, cert.clone())?;
        certs.add(APP, cert)?;
        let account = Uuid::new_v4();
        let listener = Listener::new(
            Device {
                tailnet: "private".into(),
                fqdn: DEVICE.into(),
                ips: vec!["100.64.0.1".parse()?],
            },
            Naming::Domains(HashMap::from([(account, "dev.example".into())])),
            Arc::new(certs),
            provider.clone(),
        )?;
        let claim = listener.reserve(APP, account, Uuid::new_v4(), 1, None)?;
        let _lease = claim.bind(
            Publication {
                run: 1,
                revision: 1,
            },
            Arc::new("127.0.0.1:29019".parse::<SocketAddrV4>()?),
            Access::Paired,
        )?;
        let proof = || Evidence {
            peer: listener.peer("client", 45, NonZeroU64::MIN).unwrap(),
            source: "100.64.0.2:41237".parse().unwrap(),
            destination: "100.64.0.1:443".parse().unwrap(),
            service: None,
        };
        for wrong in [
            Evidence {
                service: Some((NonZeroU64::MIN, DEVICE.into())),
                ..proof()
            },
            Evidence {
                destination: "100.64.0.3:443".parse()?,
                ..proof()
            },
            Evidence {
                destination: "100.64.0.1:444".parse()?,
                ..proof()
            },
            Evidence {
                source: "127.0.0.1:12345".parse()?,
                ..proof()
            },
        ] {
            assert!(
                listener
                    .accept_device(UnixStream::pair()?.0, wrong, |_, _| async {})
                    .is_err()
            );
        }
        for (host, alpn, reserved, expected) in [
            (DEVICE, "h2", false, Some(true)),
            (DEVICE, "http/1.1", true, Some(false)),
            (DEVICE, "unrelated", false, None),
            (DEVICE, "", false, None),
            ("alias.dev.example", "h2", false, None),
            (FIRST, "h2", false, None),
            (APP, "http/1.1", false, None),
            (APP, "http/1.1", true, None),
        ] {
            let mut evidence = proof();
            if reserved {
                evidence.peer.control_only();
            }
            let (edge, browser) = UnixStream::pair()?;
            let (sent, received) = oneshot::channel();
            let job = tokio::spawn(listener.accept_device(
                edge,
                evidence,
                |mut channel, h2| async move {
                    let _ = sent.send(h2);
                    let _ = channel.shutdown().await;
                },
            )?);
            browser.set_nonblocking(true)?;
            let mut client = ClientConfig::builder_with_provider(provider.clone())
                .with_safe_default_protocol_versions()?
                .with_root_certificates(roots.clone())
                .with_no_client_auth();
            if !alpn.is_empty() {
                client.alpn_protocols.push(alpn.as_bytes().to_vec());
            }
            let browser = TlsConnector::from(Arc::new(client))
                .connect(
                    ServerName::try_from(host)?,
                    tokio::net::UnixStream::from_std(browser)?,
                )
                .await;
            assert_eq!(
                browser.is_ok(),
                expected.is_some() || (host == APP && !reserved)
            );
            drop(browser);
            assert_eq!(received.await.ok(), expected);
            job.await?;
        }
        Ok(())
    }

    #[test]
    fn private_reservations_never_cross_local_or_account_boundaries() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let domains = |first: &str, second: &str| {
            listener(Naming::Domains(HashMap::from([
                (a, first.into()),
                (b, second.into()),
            ])))
        };
        for zone in [
            "dev.example",
            "nested.dev.example",
            "account.localhost",
            "tail-test.ts.net",
            "ts.net",
        ] {
            assert!(domains("dev.example", zone).is_err());
        }
        let apps = domains("dev-a.example", "dev-b.example").unwrap();
        let reserve = |name: &str| apps.reserve(name, a, Uuid::new_v4(), 1, None);
        for name in [
            "one.localhost",
            "one.local",
            DEVICE,
            FIRST,
            "two.dev-b.example",
            "nested.one.dev-a.example",
            "*.dev-a.example",
            "one.dev-a.example.",
        ] {
            assert!(reserve(name).is_err(), "{name}");
        }
        let name = "one.dev-a.example";
        assert!(
            apps.reserve(name, a, Uuid::new_v4(), 1, service(1, "100.64.0.2"))
                .is_err()
        );
        assert!(
            apps.edge
                .routes
                .reserve(name, a, Uuid::new_v4(), 1)
                .is_err()
        );
        assert!(policy::Sni::local(name.into()).is_none());
        assert!(policy::Sni::private("one.localhost".into()).is_none());
        let claim = reserve(name).unwrap();
        assert!(apps.retire(&claim));
        assert!(reserve(name).is_err());
    }

    #[test]
    fn services_require_an_opaque_label_and_unique_approved_destination() {
        let apps = listener(Naming::Services).unwrap();
        let reserve =
            |name: &str, service| apps.reserve(name, Uuid::new_v4(), Uuid::new_v4(), 1, service);
        for name in [
            DEVICE,
            "app-abcdefghij.other.ts.net",
            "shop-abcdef2345.tail-test.ts.net",
            "app-0123456789.tail-test.ts.net",
            "app-abcd.tail-test.ts.net",
        ] {
            assert!(reserve(name, service(1, "100.64.0.2")).is_err(), "{name}");
        }
        assert!(reserve(FIRST, None).is_err());
        for ip in ["100.64.0.1", "127.0.0.1", "::1", "192.0.2.2"] {
            assert!(reserve(FIRST, service(1, ip)).is_err());
        }
        reserve(FIRST, service(1, "100.64.0.2")).unwrap();
        assert!(reserve(SECOND, service(1, "100.64.0.3")).is_err());
        assert!(reserve(SECOND, service(2, "100.64.0.2")).is_err());
        reserve(SECOND, service(2, "100.64.0.3")).unwrap();
    }

    #[tokio::test]
    async fn a_live_grant_cannot_override_wrong_transport_evidence() {
        let apps = listener(Naming::Services).unwrap();
        let claim = apps
            .reserve(
                FIRST,
                Uuid::new_v4(),
                Uuid::new_v4(),
                1,
                service(7, "100.64.0.2"),
            )
            .unwrap();
        let run = Publication {
            run: 1,
            revision: 1,
        };
        let backend = Arc::new("127.0.0.1:29019".parse::<SocketAddrV4>().unwrap());
        let lease = claim.bind(run, backend, Access::Paired).unwrap();
        let entry = apps.edge.routes.entry(FIRST).unwrap();
        let Binding::Tailnet(target) = &entry.binding else {
            panic!("expected private target")
        };
        let incarnation = NonZeroU64::new(5).unwrap();
        let peer = || apps.peer("peer", 27, incarnation).unwrap();
        let _grant = lease
            .approve(
                &peer().identity(),
                &"x".repeat(32),
                std::time::Duration::from_secs(60),
            )
            .unwrap();
        let evidence = |id, host: &str, ip: &str| Evidence {
            peer: peer(),
            source: "100.64.0.8:45678".parse().unwrap(),
            destination: ip.parse().unwrap(),
            service: NonZeroU64::new(id).map(|id| (id, host.into())),
        };
        let admits = |evidence| {
            target
                .admit(FIRST.into(), evidence, &entry.reservation)
                .is_some()
        };
        assert!(admits(evidence(7, FIRST, "100.64.0.2:443")));
        assert!(!admits(evidence(0, FIRST, "100.64.0.2:443")));
        assert!(!admits(evidence(8, FIRST, "100.64.0.2:443")));
        assert!(!admits(evidence(7, SECOND, "100.64.0.2:443")));
        assert!(!admits(evidence(7, FIRST, "100.64.0.3:443")));
        let (tls, _other) = UnixStream::pair().unwrap();
        assert!(
            apps.accept(tls, evidence(7, FIRST, "100.64.0.2:1443"))
                .is_err()
        );
        assert!(apps.peer("peer", 0, incarnation).is_err());
        assert!(apps.peer("other/peer", 27, incarnation).is_err());
        assert_ne!(
            peer().identity(),
            apps.peer("peer", 27, NonZeroU64::new(6).unwrap())
                .unwrap()
                .identity()
        );
        assert!(
            apps.reactivate_service(&claim, service(8, "100.64.0.2").unwrap())
                .is_err()
        );
        drop(lease);
        assert!(!admits(evidence(7, FIRST, "100.64.0.2:443")));
        for stale in [
            service(7, "100.64.0.2"),
            service(6, "100.64.0.2"),
            service(8, "100.64.0.3"),
        ] {
            assert!(apps.reactivate_service(&claim, stale.unwrap()).is_err());
        }
        let updated = apps
            .reactivate_service(&claim, service(8, "100.64.0.2").unwrap())
            .unwrap();
        assert!(!apps.retire(&claim));
        assert!(
            apps.reactivate_service(&claim, service(9, "100.64.0.2").unwrap())
                .is_err()
        );
        assert!(apps.retire(&updated));
    }
}
