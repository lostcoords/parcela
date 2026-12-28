//! One optional review service on the embedded device. The adapter alone
//! approves transport incarnations. No app or account receives a Claim.
mod control;
mod coverage;
pub(super) use control::Control;
#[cfg(test)]
pub(crate) use coverage::TestOperator;
pub use coverage::{Coverage, CoverageLease};

use super::{Binding, Claim, Destination, Listener, Naming, Occupant, Peer, Pool, Target, issuer};
use crate::ingress::{Registry, grant::preview::Launch};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    num::NonZeroU64,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::watch;
use uuid::Uuid;

const SUFFIX_LEN: usize = 16;

#[derive(Clone)]
pub struct Reviews(Arc<Namespace>);

struct Namespace {
    control: String,
    zone: Option<String>,
    ips: Vec<IpAddr>,
    tls: Arc<rustls::ServerConfig>,
    coverage: OnceLock<coverage::Bindings>,
    generation: Arc<AtomicU64>,
    routes: Registry,
    // The review service owns its own limits, even if the same OS account
    // also has ordinary app shares with different quotas on this device.
    service: Uuid,
    connections: Pool,
    cancellations: Pool,
    approvals: Mutex<HashMap<String, Arc<Approval>>>,
    used: Mutex<HashSet<Uuid>>,
}

/// A process-local authority. The UUID identifies exactly one approval of
/// this node, user and transport incarnation on this listener.
#[derive(Clone)]
pub struct Reviewer {
    reviews: Reviews,
    approval: Arc<Approval>,
    control: Option<Arc<coverage::Binding>>,
    cancellation_only: bool,
}

struct Approval {
    id: Uuid,
    account: Uuid,
    peer: String,
    incarnation: NonZeroU64,
    generation: u64,
    revoked: watch::Sender<bool>,
    claims: Mutex<Vec<Claim>>,
}

pub(in crate::ingress) struct PrivateClaim {
    pub(in crate::ingress) claim: Claim,
    reviewer: Reviewer,
}

impl PrivateClaim {
    pub(in crate::ingress) fn admission(&self) -> Result<(String, String)> {
        ensure!(self.reviewer.active(), "review peer revoked");
        self.reviewer.reviews.covered(&self.claim.name)?;
        Ok((
            self.reviewer.approval.peer.clone(),
            format!("https://{}", self.reviewer.control()),
        ))
    }
}

impl Drop for PrivateClaim {
    fn drop(&mut self) {
        let mut active = self.reviewer.approval.claims.lock().expect("review claims");
        active.retain(|c| c.id != self.claim.id);
        self.reviewer.reviews.0.routes.retire(&self.claim);
    }
}

fn site(host: &str) -> Result<&str> {
    ensure!(
        issuer::external_name(host) && host != "ts.net" && !host.ends_with(".ts.net"),
        "expected an operator domain"
    );
    psl::domain_str(host).context("expected a registrable domain")
}

impl Listener {
    /// Provision before sharing the listener. The operator is responsible
    /// for exact private DNS and TLS on the control site. Only an execution
    /// enrollment may add a separate wildcard for disposable guests.
    pub fn reviews(&mut self, control: &str, zone: Option<&str>) -> Result<Reviews> {
        let Naming::Domains(zones) = &self.naming else {
            anyhow::bail!("reviews require operator domains");
        };
        ensure!(self.reviews.is_none(), "review service already configured");
        Reviews::validate_sites(control, zone, zones.values().map(String::as_str))?;
        let reviews = Reviews(Arc::new(Namespace {
            control: control.into(),
            zone: zone.map(str::to_owned),
            ips: self.device.ips.clone(),
            tls: self.edge.tls.config().clone(),
            coverage: OnceLock::new(),
            generation: self.generation.clone(),
            routes: self.edge.routes.clone(),
            service: Uuid::new_v4(),
            // Keep the same total, node and user limits. Overflow stays
            // on ordinary device streams, outside the dashboard reserve.
            connections: Pool::new(20, 4, 6),
            cancellations: Pool::new(4, 2, 2),
            approvals: Mutex::default(),
            used: Mutex::default(),
        }));
        self.reviews = Some(reviews.clone());
        Ok(reviews)
    }
}

impl Reviews {
    pub(crate) fn validate_sites<'a>(
        control: &str,
        zone: Option<&str>,
        zones: impl Iterator<Item = &'a str>,
    ) -> Result<()> {
        let control_site = site(control)?;
        let preview_site = zone.map(site).transpose()?;
        ensure!(
            preview_site != Some(control_site)
                && zone.is_none_or(|zone| zone.len() + "pr-.".len() + SUFFIX_LEN <= 253),
            "expected a dedicated preview wildcard"
        );
        for app in zones {
            let app_site = site(app)?;
            ensure!(
                Some(app_site) != preview_site && app_site != control_site,
                "review sites must exclude trusted apps"
            );
        }
        Ok(())
    }

    pub fn control(&self) -> &str {
        &self.0.control
    }

    /// Call only on affirmative, monitored transport evidence. A loss
    /// requires revoke() and a fresh adapter incarnation before reapproval.
    pub fn approve(&self, peer: &Peer, account: Uuid) -> Result<Reviewer> {
        self.register(peer, account, None)
    }

    /// A broken control socket may revoke a link while the SDK continues
    /// monitoring its peer. Only the adapter retaining the exact retired
    /// link may replace it, after another positive observation. A transport
    /// loss drops that handle and still requires a newer incarnation.
    #[cfg(any(
        test,
        all(feature = "native-review", target_os = "linux", target_arch = "x86_64")
    ))]
    pub(crate) fn reconnect(&self, peer: &Peer, retired: &Reviewer) -> Result<Reviewer> {
        ensure!(
            retired.approval.peer == peer.identity() && Arc::ptr_eq(&self.0, &retired.reviews.0),
            "changed review peer"
        );
        self.register(peer, retired.account(), Some(&retired.approval))
    }

    fn register(
        &self,
        peer: &Peer,
        account: Uuid,
        retry: Option<&Arc<Approval>>,
    ) -> Result<Reviewer> {
        ensure!(
            Arc::ptr_eq(&peer.listener, &self.0.generation)
                && !peer.control_only
                && !account.is_nil()
                && self.0.routes.stopped.has_changed().is_ok(),
            "invalid review peer"
        );
        let mut approvals = self.0.approvals.lock().expect("review approvals");
        if let Some(previous) = approvals.get(&peer.node) {
            ensure!(
                *previous.revoked.borrow()
                    && match retry {
                        Some(expected) => Arc::ptr_eq(previous, expected),
                        None => previous.incarnation < peer.incarnation,
                    },
                "active or stale review peer"
            );
        } else {
            ensure!(
                retry.is_none() && approvals.len() < 1024,
                "review peer limit"
            );
        }
        let approval = Arc::new(Approval {
            id: Uuid::new_v4(),
            account,
            peer: peer.identity(),
            incarnation: peer.incarnation,
            generation: self.0.generation.fetch_add(1, Ordering::Release) + 1,
            revoked: watch::channel(false).0,
            claims: Mutex::default(),
        });
        approvals.insert(peer.node.clone(), approval.clone());
        Ok(Reviewer {
            reviews: self.clone(),
            approval,
            control: None,
            cancellation_only: false,
        })
    }

    pub(super) fn admit(&self, peer: &Peer) -> Option<(Reviewer, Arc<Occupant>)> {
        let approval = self.0.approvals.lock().ok()?.get(&peer.node)?.clone();
        let control = self.covered(self.control()).ok()?;
        if peer.generation < approval.generation
            || peer.generation < control.generation
            || peer.identity() != approval.peer
            || *approval.revoked.borrow()
        {
            return None;
        }
        let (permit, cancellation_only) = match self.0.connections.take(peer) {
            Ok(permit) => (permit, false),
            Err(_) => (self.0.cancellations.take(peer).ok()?, true),
        };
        let reviewer = Reviewer {
            reviews: self.clone(),
            approval,
            control: Some(control),
            cancellation_only,
        };
        Some((reviewer, permit))
    }
}

impl Reviewer {
    pub fn id(&self) -> Uuid {
        self.approval.id
    }

    pub fn account(&self) -> Uuid {
        self.approval.account
    }

    pub fn control(&self) -> &str {
        self.reviews.control()
    }

    pub fn active(&self) -> bool {
        !*self.approval.revoked.borrow()
            && self.reviews.0.routes.stopped.has_changed().is_ok()
            && self.control.as_ref().is_none_or(|site| site.active())
    }

    pub async fn revoked(&self) {
        let mut revoked = self.approval.revoked.subscribe();
        let mut stopped = self.reviews.0.routes.stopped.clone();
        tokio::select! {
            _ = revoked.wait_for(|ended| *ended) => {},
            _ = stopped.changed() => {},
            _ = coverage::lost(self.control.as_deref()) => {},
        }
    }

    /// Cancel control requests, route admission and upgraded streams even
    /// while the trusted controller is waiting for an external decision.
    pub fn revoke(&self) {
        let mut claims = self.approval.claims.lock().expect("review claims");
        self.approval.revoked.send_replace(true);
        for claim in claims.drain(..) {
            self.reviews.0.routes.retire(&claim);
        }
    }

    /// Reserve on the cancellable side of boot. The ticket, grant and
    /// publication are created later, together, by Launch::ready_private.
    pub fn launch(&self, id: Uuid, session: Uuid) -> Result<Launch> {
        let mut claims = self.approval.claims.lock().expect("review claims");
        ensure!(
            self.active() && !id.is_nil() && !session.is_nil(),
            "invalid review launch"
        );
        let ns = &self.reviews.0;
        let zone = ns.zone.as_deref().context("review inbox is read-only")?;
        ensure!(
            ns.used.lock().expect("review runs").insert(id),
            "review launch already used"
        );
        for _ in 0..8 {
            let name = format!("pr-{}.{zone}", suffix());
            let target = Target {
                destination: Destination::Preview {
                    ips: ns.ips.clone(),
                    peer: self.approval.peer.clone(),
                },
                original: None,
                generation: ns.generation.fetch_add(1, Ordering::Release) + 1,
                redirect: None,
            };
            let claim = match ns
                .routes
                .insert(&name, ns.service, id, 32, Binding::Tailnet(target))
            {
                Err(_)
                    if ns
                        .routes
                        .names
                        .read()
                        .expect("route directory")
                        .taken(&name) =>
                {
                    continue;
                }
                other => other?,
            };
            claims.push(claim.clone());
            drop(claims);
            return Launch::private(
                session,
                PrivateClaim {
                    claim,
                    reviewer: self.clone(),
                },
            );
        }
        anyhow::bail!("preview name unavailable")
    }
}

fn suffix() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    Sha256::digest(Uuid::new_v4().as_bytes())[..SUFFIX_LEN]
        .iter()
        .map(|b| char::from(ALPHABET[(b & 31) as usize]))
        .collect()
}
