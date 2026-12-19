//! Monitor operator-approved peers on the existing embedded device.
//! Dashboard pairing and ordinary app admission are independent. Only a
//! verified control request can establish a link to the review service.
use super::{Endpoint, Gateway, Relay, page};
use crate::ingress::tailnet::{Coverage, Listener, Reviewer, Reviews};
use anyhow::{Result, ensure};
use hyper::{Request, body::Bytes};
use parcela_tsnet::{Destination, Device, Incoming, Peer};
use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroU64,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};
use tokio::{
    sync::OnceCell,
    task::spawn_blocking,
    time::{MissedTickBehavior, interval, sleep, timeout},
};

const CHECK: Duration = Duration::from_millis(200);
const STALL: Duration = Duration::from_secs(1);

/// One allowlist per installation. The SDK binds node and numeric user to
/// the configured tailnet and supplies a new incarnation after a loss.
pub type Allowed = BTreeMap<String, NonZeroU64>;

pub struct Bridge {
    endpoint: Endpoint,
    reviews: Reviews,
    coverage: Coverage,
    allowed: OnceLock<Allowed>,
    book: Mutex<Book>,
}

#[derive(Default)]
struct Book {
    gateway: Weak<Gateway>,
    links: HashMap<String, Arc<Link>>,
}

/// This handle can only serve a request admitted by the same listener
/// for the same peer. Losing coverage or registration retires the ID.
pub struct Link {
    source: Peer,
    owner: Reviewer,
    gateway: Weak<Gateway>,
    relay: OnceCell<Relay>,
}

impl Link {
    pub async fn handle(&self, reviewer: Reviewer, request: Request<Bytes>) -> page::Reply {
        if self.owner.id() != reviewer.id() || !reviewer.active() {
            return page::denied();
        }
        // At most one registration per peer. No other peer, dashboard or
        // preview stream waits for the service to answer this handshake.
        let relay = self.relay.get_or_try_init(|| async {
            let Some(gateway) = self.gateway.upgrade() else {
                anyhow::bail!("review service offline")
            };
            gateway.attach(self.owner.clone()).await
        });
        match relay.await {
            Ok(relay) => relay.handle(reviewer, request).await,
            Err(_) => page::denied(),
        }
    }
}

pub fn validate(allowed: &Allowed) -> Result<()> {
    ensure!(
        (1..=32).contains(&allowed.len())
            && allowed.keys().all(|node| {
                (1..=100).contains(&node.len())
                    && !node.contains("tskey-")
                    && node
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            }),
        "expected one to 32 distinct review nodes with numeric user IDs"
    );
    Ok(())
}

impl Bridge {
    pub fn new(endpoint: Endpoint, reviews: Reviews, coverage: Coverage) -> Result<Self> {
        ensure!(
            reviews.control() == endpoint.assignment().control,
            "wrong review site"
        );
        Ok(Self {
            endpoint,
            reviews,
            coverage,
            allowed: OnceLock::new(),
            book: Mutex::default(),
        })
    }

    /// An outage can be repaired without restarting healthy apps. The
    /// same policy pins must be restored. A different allowlist needs a
    /// new enrollment, listener and bridge.
    pub(crate) fn restore(&self, allowed: Allowed) -> Result<()> {
        validate(&allowed)?;
        if let Err(other) = self.allowed.set(allowed) {
            ensure!(self.allowed.get() == Some(&other), "review peers changed");
        }
        Ok(())
    }

    /// Run in the adapter's blocking accept worker. Never use a dashboard
    /// reserve or a Service connection for review traffic. After this call
    /// mint the ordinary listener evidence, including its new generation.
    pub fn accept(
        &self,
        device: &Device,
        listener: &Listener,
        incoming: &Incoming,
    ) -> Option<Arc<Link>> {
        if incoming.control_only || incoming.listener != Destination::Node {
            return None;
        }
        self.observe(listener, &incoming.peer, |peer| {
            device.review_peer(peer).is_ok()
        })
    }

    fn observe(
        &self,
        listener: &Listener,
        peer: &Peer,
        verified: impl FnOnce(&Peer) -> bool,
    ) -> Option<Arc<Link>> {
        let user = self.allowed.get()?.get(&peer.node)?;
        if user.get() != peer.user {
            return None;
        }
        let positive = verified(peer);
        let mut book = self.book.lock().expect("review peers");
        let old = book.links.get(&peer.node);
        if old.is_some_and(|old| old.source.incarnation > peer.incarnation) {
            return None;
        }
        if !positive {
            if let Some(old) = book.links.remove(&peer.node) {
                old.owner.revoke();
            }
            return None;
        }
        let gateway = book.gateway.upgrade()?;
        let transport = listener
            .peer(&peer.node, peer.user, peer.incarnation)
            .ok()?;
        let account = self.endpoint.assignment().account;
        let owner = match old {
            Some(link) if link.source.incarnation == peer.incarnation => {
                if link.owner.active() && Weak::ptr_eq(&link.gateway, &book.gateway) {
                    return Some(link.clone());
                }
                link.owner.revoke();
                self.reviews.reconnect(&transport, &link.owner)
            }
            previous => {
                if let Some(old) = previous {
                    old.owner.revoke();
                }
                self.reviews.approve(&transport, account)
            }
        }
        .ok()?;
        let link = Arc::new(Link {
            source: peer.clone(),
            gateway: Arc::downgrade(&gateway),
            owner,
            relay: OnceCell::new(),
        });
        book.links.insert(peer.node.clone(), link.clone());
        Some(link)
    }

    fn snapshot(&self) -> Vec<Arc<Link>> {
        self.book
            .lock()
            .expect("review peers")
            .links
            .values()
            .cloned()
            .collect()
    }

    fn lost(&self, link: &Link) {
        let mut book = self.book.lock().expect("review peers");
        // An old check may finish after a reconnect. A confirmed transport
        // loss retires every link for that incarnation, never a newer one.
        if let Some(current) = book.links.get(&link.source.node)
            && current.source.incarnation == link.source.incarnation
        {
            current.owner.revoke();
            book.links.remove(&link.source.node);
        }
    }

    async fn monitor(&self, device: Arc<Device>) {
        let mut tick = interval(CHECK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let links = self.snapshot();
            if links.is_empty() {
                continue;
            }
            let sdk = device.clone();
            let mut worker = spawn_blocking(move || {
                links
                    .into_iter()
                    .filter(|link| sdk.review_peer(&link.source).is_err())
                    .collect::<Vec<_>>()
            });
            match timeout(STALL, &mut worker).await {
                Ok(Ok(lost)) => {
                    for link in lost {
                        self.lost(&link);
                    }
                }
                Ok(Err(_)) => return,
                Err(_) => {
                    // Never accumulate stalled workers or leave idle
                    // browser approvals live without positive monitoring.
                    self.close();
                    let _ = worker.await;
                    return;
                }
            }
        }
    }

    fn close(&self) {
        let mut book = self.book.lock().expect("review peers");
        book.gateway = Weak::new();
        for link in book.links.values() {
            link.owner.revoke();
        }
    }

    async fn coverage(&self) {
        loop {
            if let Ok(gateway) = Gateway::open(self.endpoint.clone(), self.coverage.clone()).await {
                let gateway = Arc::new(gateway);
                self.book.lock().expect("review peers").gateway = Arc::downgrade(&gateway);
                gateway.lost().await;
                self.close();
                let _ = gateway.shutdown().await;
            }
            sleep(Duration::from_secs(5)).await;
        }
    }

    /// Own this future alongside the device listener. A review outage
    /// must never take down private apps, dashboards or local HTTPS.
    pub async fn run(&self, device: Arc<Device>) {
        struct Guard<'a>(&'a Bridge);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.close();
            }
        }
        let _guard = Guard(self);
        tokio::select! {
            _=self.monitor(device)=>{},
            _=self.coverage()=>{},
        }
    }
}

#[cfg(test)]
mod tests;
