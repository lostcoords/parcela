//! Reservations survive a stop. Each publication has a unique cancellation
//! channel. A delayed stop or renewal can never act on its successor.
use super::{
    Access, Backend, Binding, Grant, Grants,
    grant::Admission,
    lifetime::{Lifetime, Owner, Work},
};
use anyhow::{Result, ensure};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(5);

/// Ordered within one reservation and listener lifetime. A service may
/// restart or reattach without advancing the whole workspace's run.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Publication {
    pub run: u64,
    pub revision: u64,
}

pub(super) struct Reservation {
    pub shortcut: Option<Arc<super::shortcut::Shortcut>>,
    pub redirect: Option<Redirect>,
    account: Uuid,
    listener: watch::Receiver<()>,
    slot: Mutex<Option<Route>>,
    source_run: Option<u64>,
}

/// A short name only sends a browser to the address that owns the sign-in and
/// cookies. It never carries an application.
#[derive(Clone)]
pub(super) struct Redirect {
    name: String,
    /// Replaces the requested path, query and fragment.
    landing: Option<&'static str>,
    ready: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Redirect {
    pub(super) fn new(
        name: &str,
        landing: Option<&'static str>,
        ready: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            landing,
            ready: Arc::new(ready),
        }
    }

    pub fn location(&self, uri: &hyper::Uri, port: u16) -> Option<hyper::header::HeaderValue> {
        if !self.live() {
            return None;
        }
        let path = self
            .landing
            .unwrap_or_else(|| uri.path_and_query().map_or("/", |value| value.as_str()));
        format!("{}{path}", super::shortcut::origin(&self.name, port))
            .parse()
            .ok()
    }

    pub(super) fn live(&self) -> bool {
        (self.ready)()
    }
}

/// A backend going away ends this publication, even if the same socket
/// or certificate later returns. The next publication gets a new signal.
struct Evidence {
    backend: Arc<dyn Backend>,
    idle: Arc<tokio::sync::Semaphore>,
    lost: watch::Sender<bool>,
}

impl Evidence {
    fn live(&self) -> bool {
        if *self.lost.borrow() {
            return false;
        }
        if !self.backend.available() {
            self.lost.send_replace(true);
            return false;
        }
        !*self.lost.borrow()
    }

    async fn revoked(&self) {
        let mut lost = self.lost.subscribe();
        while self.live() {
            tokio::select! {
                _ = lost.changed() => return,
                // Recheck long-running transfers even without new requests.
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
        }
    }
}

/// Read-only evidence for one publication. A witness cannot keep its
/// owner alive, authorize requests or follow the name to a successor.
#[derive(Clone)]
pub struct Witness {
    evidence: Arc<Evidence>,
    life: Lifetime,
    listener: watch::Receiver<()>,
}

impl Witness {
    pub fn live(&self) -> bool {
        matches!(self.listener.has_changed(), Ok(false)) && self.life.live() && self.evidence.live()
    }
}

#[derive(Clone)]
pub(super) struct Route {
    witness: Witness,
    pub grants: Option<Grants>,
    pub dashboard: bool,
    publication: Publication,
}

/// The owner keeps this handle while it has current evidence for the backend.
/// Dropping the handle withdraws this publication, including upgraded streams.
#[must_use = "dropping the lease immediately withdraws the route"]
pub struct Lease {
    witness: Witness,
    grants: Option<Grants>,
    life: Owner,
}

pub(super) struct Operation {
    pub route: Route,
    pub browser: Option<Admission>,
    _grant: Option<Work>,
    _route: Work,
    _quota: super::quota::Permit,
}

impl Reservation {
    #[cfg(test)]
    pub fn new(account: Uuid, listener: watch::Receiver<()>) -> Self {
        Self::for_binding(account, listener, &Binding::Loopback(None))
    }

    pub fn for_binding(account: Uuid, listener: watch::Receiver<()>, binding: &Binding) -> Self {
        Self {
            account,
            listener,
            shortcut: match binding {
                Binding::Shortcut(shortcut) => Some(shortcut.clone()),
                _ => None,
            },
            redirect: match binding {
                Binding::Short(redirect) => Some(redirect.clone()),
                #[cfg(feature = "private-ingress")]
                Binding::Tailnet(target) => target.redirect.clone(),
                _ => None,
            },
            slot: Mutex::new(None),
            // Every private alias belongs to one local publication.
            // A replacement must explicitly request a new alias.
            source_run: match binding {
                #[cfg(all(target_os = "linux", feature = "native-lan"))]
                Binding::Lan(target) => Some(target.original.publication.run),
                #[cfg(any(
                    all(test, feature = "private-ingress"),
                    all(target_os = "linux", feature = "native-tailnet")
                ))]
                Binding::Tailnet(target) => target.original().map(|route| route.publication.run),
                _ => None,
            },
        }
    }

    #[cfg(test)]
    pub fn publish(
        &self,
        account: Uuid,
        publication: Publication,
        backend: impl Backend,
    ) -> Result<Lease> {
        self.bind(account, publication, Arc::new(backend), Access::Local)
    }

    pub fn bind(
        &self,
        account: Uuid,
        publication: Publication,
        backend: Arc<dyn Backend>,
        access: Access,
    ) -> Result<Lease> {
        ensure!(
            matches!(self.listener.has_changed(), Ok(false)),
            "listener stopped"
        );
        ensure!(account == self.account, "wrong account for this name");
        ensure!(self.redirect.is_none(), "redirect-only name");
        ensure!(
            publication.run > 0 && publication.revision > 0,
            "invalid publication"
        );
        let mut slot = self.slot.lock().expect("route slot");
        if let Some(run) = self.source_run {
            ensure!(run == publication.run, "wrong source run");
            ensure!(slot.is_none(), "reservation already used");
        }
        if let Some(current) = slot.as_ref() {
            ensure!(!current.active(), "name already published");
            ensure!(
                !current.grants.as_ref().is_some_and(Grants::is_preview),
                "preview origin already used"
            );
            ensure!(publication > current.publication, "stale publication");
        }
        let (owner, life) = Owner::start(TTL)?;
        let grants = (access == Access::Paired).then(Grants::default);
        let evidence = Arc::new(Evidence {
            backend,
            idle: Arc::new(tokio::sync::Semaphore::new(8)),
            lost: watch::channel(false).0,
        });
        let witness = Witness {
            evidence,
            life,
            listener: self.listener.clone(),
        };
        *slot = Some(Route {
            witness: witness.clone(),
            grants: grants.clone(),
            dashboard: access == Access::Dashboard,
            publication,
        });
        Ok(Lease {
            witness,
            grants,
            life: owner,
        })
    }

    pub fn current(&self) -> Option<Route> {
        self.slot
            .lock()
            .expect("route slot")
            .as_ref()
            .filter(|r| r.active())
            .cloned()
    }
}

impl Lease {
    pub fn witness(&self) -> Witness {
        self.witness.clone()
    }

    /// The granting capability belongs to this publication, never to a
    /// free-standing ACL that could be reused for a different service.
    pub fn approve(&self, peer: &str, token: &str, ttl: Duration) -> Result<Grant> {
        self.live_grants()?.approve(peer, token, ttl)
    }

    pub(super) fn live_grants(&self) -> Result<&Grants> {
        ensure!(self.witness.live(), "publication closed");
        self.grants
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("local publication"))
    }

    pub(super) fn renew_through(&self, end: super::lifetime::Deadline) -> bool {
        self.witness.live()
            && super::lifetime::Deadline::after(TTL)
                .is_ok_and(|beat| self.life.renew_until(beat.capped(end)))
    }

    /// A late heartbeat cannot revive a dead publication.
    pub fn renew(&self) -> bool {
        self.witness.live() && self.life.renew(TTL)
    }

    pub(crate) fn receipt(&self) -> super::Drain {
        self.life.receipt()
    }

    pub async fn withdraw(self) -> std::io::Result<()> {
        self.life.drain().await
    }
}

impl Route {
    pub fn local(
        &self,
        request: super::LocalRequest,
        control: Option<super::Channel>,
    ) -> Option<super::Opening<'_>> {
        if self.dashboard || self.grants.is_some() {
            return None;
        }
        self.witness.evidence.backend.local(request, control)
    }

    pub fn same_publication(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.witness.evidence, &other.witness.evidence)
    }

    pub fn park(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        self.witness.evidence.idle.clone().try_acquire_owned().ok()
    }

    pub fn driver(&self) -> Option<Work> {
        self.witness.life.enter()
    }

    pub fn open(&self) -> super::Opening<'_> {
        self.witness.evidence.backend.open()
    }

    pub fn active(&self) -> bool {
        self.witness.live()
    }

    pub async fn revoked(mut self) {
        tokio::select! {
            _ = self.witness.listener.changed() => {},
            _ = self.witness.evidence.revoked() => {},
            _ = self.witness.life.revoked() => {}
        }
    }

    pub fn enter(
        self,
        headers: &hyper::HeaderMap,
        peer: &str,
        quota: Arc<super::quota::Quota>,
    ) -> Result<Arc<Operation>, hyper::StatusCode> {
        use hyper::StatusCode;
        if !self.active() {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        let browser = self
            .grants
            .as_ref()
            .map(|grants| grants.check(headers, peer).ok_or(StatusCode::FORBIDDEN))
            .transpose()?;
        let grant = browser
            .as_ref()
            .map(|grant| grant.lifetime.enter().ok_or(StatusCode::FORBIDDEN))
            .transpose()?;
        let route = self
            .witness
            .life
            .enter()
            .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
        let permit = quota.take().ok_or(StatusCode::TOO_MANY_REQUESTS)?;
        Ok(Arc::new(Operation {
            route: self,
            browser,
            _grant: grant,
            _route: route,
            _quota: permit,
        }))
    }
}

impl Operation {
    pub fn active(&self) -> bool {
        self.route.admitted(self.browser.as_ref())
    }

    pub async fn revoked(&self) {
        self.route.guard(self.browser.as_ref()).await;
    }
}

impl Route {
    fn admitted(&self, browser: Option<&Admission>) -> bool {
        self.active() && browser.is_none_or(|grant| grant.lifetime.live())
    }

    /// Pooled local drivers outlive individual operations but must still
    /// check the publication on every wake, even before timers run on resume.
    pub async fn guard(&self, browser: Option<&Admission>) {
        let signal = async {
            match browser {
                Some(g) => tokio::select! {
                    _ = self.clone().revoked() => {},
                    _ = g.lifetime.clone().revoked() => {},
                },
                None => self.clone().revoked().await,
            }
        };
        tokio::pin!(signal);
        std::future::poll_fn(|cx| {
            if self.admitted(browser) {
                signal.as_mut().poll(cx)
            } else {
                std::task::Poll::Ready(())
            }
        })
        .await
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddrV4};
    use tokio::time::Instant;
    use tokio::time::advance;

    fn first(run: u64) -> Publication {
        Publication { run, revision: 1 }
    }

    #[tokio::test(start_paused = true)]
    async fn old_writer_cannot_replace_revoke_or_revive_a_lease() {
        let owner = Uuid::new_v4();
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 29015);
        let (_listener, lifetime) = watch::channel(());
        let slot = Reservation::new(owner, lifetime);
        assert!(slot.publish(Uuid::new_v4(), first(1), addr).is_err());
        let lease = slot.publish(owner, first(1), addr).unwrap();
        let original = slot.current().unwrap();
        assert!(slot.publish(owner, first(2), addr).is_err());
        advance(TTL - Duration::from_secs(1)).await;
        assert!(lease.renew());
        advance(Duration::from_secs(2)).await;
        assert!(original.active());
        advance(TTL).await;
        assert!(slot.current().is_none());
        assert!(slot.publish(owner, first(1), addr).is_err());
        let next = slot.publish(owner, first(2), addr).unwrap();
        assert!(!lease.renew());
        drop(lease);
        original.revoked().await;
        assert_eq!(slot.current().unwrap().publication, first(2));
        drop(next);
        assert!(slot.current().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn witness_is_read_only_and_tied_to_the_original_listener_and_owner() {
        let owner = Uuid::new_v4();
        let (listener, lifetime) = watch::channel(());
        let slot = Reservation::new(owner, lifetime);
        let app = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 29017);
        let lease = slot.publish(owner, first(1), app).unwrap();
        let original = lease.witness();
        assert!(original.live());
        lease.withdraw().await.unwrap();
        assert!(!original.live());
        let next = slot.publish(owner, first(2), app).unwrap();
        assert!(!original.live());
        let current = next.witness();
        assert!(current.live());
        drop(listener);
        assert!(!current.live());
    }

    #[tokio::test(start_paused = true)]
    async fn restart_replaces_one_endpoint_within_a_run() {
        let owner = Uuid::new_v4();
        let (_listener, lifetime) = watch::channel(());
        let api = Reservation::new(owner, lifetime.clone());
        let web = Reservation::new(owner, lifetime);
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 29018);
        let previous = api.publish(owner, first(3), addr).unwrap();
        advance(TTL - Duration::from_secs(1)).await;
        let other = web
            .publish(
                owner,
                first(3),
                SocketAddrV4::new(Ipv4Addr::LOCALHOST, 29019),
            )
            .unwrap();
        advance(Duration::from_secs(1)).await;
        let restart = Publication {
            run: 3,
            revision: 2,
        };
        let next = api.publish(owner, restart, addr).unwrap();
        assert!(!previous.renew());
        drop(previous);
        assert_eq!(api.current().unwrap().publication, restart);
        assert!(other.renew());
        assert_eq!(web.current().unwrap().publication, first(3));
        drop(next);
        for stale in [
            first(3),
            restart,
            Publication {
                run: 2,
                revision: u64::MAX,
            },
            Publication {
                run: 4,
                revision: 0,
            },
        ] {
            assert!(api.publish(owner, stale, addr).is_err());
        }
        let _later = api.publish(owner, first(4), addr).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn stopped_listener_revokes_upgrades_even_when_registry_and_writer_survive() {
        let owner = Uuid::new_v4();
        let (listener, lifetime) = watch::channel(());
        let slot = Reservation::new(owner, lifetime);
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 29017);
        let lease = slot.publish(owner, first(1), address).unwrap();
        let route = slot.current().unwrap();
        let before = Instant::now();
        drop(listener);
        route.revoked().await;
        assert_eq!(Instant::now(), before);
        assert!(!lease.renew());
        assert!(slot.current().is_none());
        assert!(slot.publish(owner, first(2), address).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn transport_readiness_rechecks_authority_before_the_next_tick() {
        use crate::ingress::{Opening, quota::Quota};
        use std::{
            sync::atomic::{AtomicBool, Ordering},
            task::{Context, Waker},
        };
        struct Live(Arc<AtomicBool>);
        impl Backend for Live {
            fn open(&self) -> Opening<'_> {
                unreachable!("test only exercises admission")
            }
            fn available(&self) -> bool {
                self.0.load(Ordering::Relaxed)
            }
        }

        let owner = Uuid::new_v4();
        let (_listener, lifetime) = watch::channel(());
        let slot = Reservation::new(owner, lifetime);
        let valid = Arc::new(AtomicBool::new(true));
        let _lease = slot.publish(owner, first(1), Live(valid.clone())).unwrap();
        let operation = slot
            .current()
            .unwrap()
            .enter(&hyper::HeaderMap::new(), "", Arc::new(Quota::new(1)))
            .unwrap();
        let mut guard = std::pin::pin!(operation.revoked());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(guard.as_mut().poll(&mut cx).is_pending());
        // The stream has new bytes, but no watch or timer has fired.
        valid.store(false, Ordering::Relaxed);
        assert!(guard.as_mut().poll(&mut cx).is_ready());
    }

    #[tokio::test(start_paused = true)]
    async fn silent_supervisor_expires_open_stream() {
        let owner = Uuid::new_v4();
        let (_listener, lifetime) = watch::channel(());
        let slot = Reservation::new(owner, lifetime);
        let _lease = slot
            .publish(
                owner,
                first(1),
                SocketAddrV4::new(Ipv4Addr::LOCALHOST, 29016),
            )
            .unwrap();
        let before = Instant::now();
        slot.current().unwrap().revoked().await;
        assert_eq!(Instant::now() - before, TTL);
    }
}

#[test]
fn a_local_short_name_keeps_the_path_and_arrival_port() -> Result<()> {
    let redirect = Redirect::new("shop-abcdefghij.localhost", None, || true);
    let uri = "/cart?item=1".parse()?;
    for (port, origin) in [(443, ""), (1443, ":1443")] {
        assert_eq!(
            redirect.location(&uri, port).unwrap(),
            format!("https://shop-abcdefghij.localhost{origin}/cart?item=1")
        );
    }
    Ok(())
}
