//! A private publication exists only for one explicit invitation on a live
//! publication. The machine policy and the local publication can each
//! revoke it without waiting for another message from the agent.
use super::{Directory, PrivateStream};
use crate::{
    ingress::{
        Access, Backend, Claim, Opening, Publication, Witness,
        grant::{Pairing, Visitor, VisitorState},
        issuer::{Certificates, Slot, Status},
        lan::{Advertisement, Listener},
    },
    machine::{
        edge::{
            protocol::{Audience, Decision, Shared},
            store::Name,
        },
        policy::Machine,
    },
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::watch, task::JoinHandle, time::timeout};
use uuid::Uuid;

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
mod tailnet;

pub(super) struct Network {
    listener: Mutex<Weak<Listener>>,
    permissions: Mutex<HashMap<Uuid, watch::Sender<()>>>,
    tls: Arc<Certificates>,
    workers: Mutex<Vec<Registration>>,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            listener: Mutex::default(),
            permissions: Mutex::default(),
            tls: Arc::new(Certificates::lan()),
            workers: Mutex::default(),
        }
    }
}

pub(in crate::machine::edge) struct Invitation {
    pub run: Uuid,
    pub service: String,
    pub name: Name,
    pub publication: Publication,
    pub local: Witness,
    pub backend: Arc<PrivateStream>,
}

enum Permission {
    Lan(watch::Receiver<()>),
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    Tailnet(Option<Arc<crate::machine::edge::device::apps::Domain>>),
}

struct App {
    stream: Arc<PrivateStream>,
    permission: Permission,
    local: Witness,
    slot: Slot,
}

impl Backend for App {
    fn available(&self) -> bool {
        self.local.live()
            && self.slot.current().is_some()
            && match &self.permission {
                Permission::Lan(policy) => matches!(policy.has_changed(), Ok(false)),
                #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
                Permission::Tailnet(domain) => domain.as_ref().is_none_or(|d| d.current()),
            }
    }

    fn open(&self) -> Opening<'_> {
        Box::pin(async move {
            ensure_live(self)?;
            let stream = self.stream.open().await?;
            ensure_live(self)?;
            Ok(stream)
        })
    }
}

fn ensure_live(app: &App) -> std::io::Result<()> {
    app.available()
        .then_some(())
        .ok_or(std::io::ErrorKind::ConnectionAborted.into())
}

// Install the guards before doing any fallible or asynchronous work. Both
// remove methods compare the exact allocation, even if a name was reused.
struct Certificate {
    cache: Arc<Certificates>,
    slot: Slot,
}
impl Drop for Certificate {
    fn drop(&mut self) {
        self.cache.remove(&self.slot);
    }
}
struct Alias {
    listener: Arc<Listener>,
    claim: Claim,
}
impl Drop for Alias {
    fn drop(&mut self) {
        self.listener.retire(&self.claim);
    }
}
struct Renewal(JoinHandle<()>);
impl Drop for Renewal {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Active {
    pairing: Pairing,
    endpoint: Endpoint,
}

enum Endpoint {
    Lan(Box<Lan>),
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    Tailnet(crate::machine::edge::device::apps::Prepared),
}

struct Lan {
    ad: Advertisement,
    alias: Alias,
    _renewal: Renewal,
    _certificate: Certificate,
}

pub(in crate::machine::edge) struct Share {
    pub status: Shared,
    active: Option<Active>,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    pending: Option<tailnet::Pending>,
}

// The worker's completion is owned by the directory, independent of any
// agent, lease or cancellation task. A timed-out End, Close, or Finish
// cannot erase evidence needed by a later retry or a replacement agent.
struct Registration {
    owner: Uuid,
    run: Uuid,
    share: Uuid,
    binding: Uuid,
    worker: Weak<()>,
}

impl Network {
    fn require_idle(&self, applies: impl Fn(&Registration) -> bool) -> Result<()> {
        let mut workers = self.workers.lock().expect("mDNS workers");
        workers.retain(|w| w.worker.strong_count() != 0);
        ensure!(!workers.iter().any(applies), "mdns_withdrawal_pending");
        Ok(())
    }
}

impl Directory {
    pub(in crate::machine::edge) fn lan_drained(
        &self,
        owner: Uuid,
        run: Uuid,
        share: Option<Uuid>,
    ) -> Result<()> {
        self.network.require_idle(|w| {
            w.owner == owner && w.run == run && share.is_none_or(|s| s == w.share)
        })
    }

    pub(in crate::machine::edge) fn disallow_lan(&self, id: Uuid) {
        self.network
            .permissions
            .lock()
            .expect("permissions")
            .remove(&id);
    }

    pub(in crate::machine::edge) async fn invite(
        self: &Arc<Self>,
        policy: &watch::Sender<Arc<Machine>>,
        expected: &Machine,
        owner: Uuid,
        invite: Invitation,
    ) -> Result<Share> {
        let network = expected.lan.as_ref().context("lan_not_permitted")?;
        let port = expected.local.port;
        let entry = self.get(owner, invite.name.binding)?;
        let name = invite.name.lan()?;
        self.network.require_idle(|w| w.binding == name.binding)?;
        ensure!(invite.local.live(), "binding_changed");
        let permission = {
            // Match the policy reload lock order. A revoke followed by a
            // re-enable creates a new sender, never a new lease on an old one.
            let current = policy.borrow();
            ensure!(current.revision == expected.revision, "policy_changed");
            ensure!(
                current
                    .accounts
                    .iter()
                    .any(|a| a.id == owner && a.enabled && a.allow_lan),
                "lan_not_permitted"
            );
            self.network
                .permissions
                .lock()
                .expect("permissions")
                .entry(owner)
                .or_insert_with(|| watch::channel(()).0)
                .subscribe()
        };
        let certificate = Certificate {
            cache: self.network.tls.clone(),
            slot: self.network.tls.reserve(&name.hostname, name.binding)?,
        };
        timeout(
            Duration::from_millis(1250),
            certificate.slot.renew(&self.issuer, &self.provider),
        )
        .await
        .context("lan_certificate_unavailable")?
        .context("lan_certificate_unavailable")?;
        let app = App {
            stream: invite.backend,
            local: invite.local,
            permission: Permission::Lan(permission),
            slot: certificate.slot.clone(),
        };
        ensure!(app.available(), "binding_changed");
        let listener = {
            let mut guard = self.network.listener.lock().expect("LAN listener");
            if let Some(listener) = guard.upgrade().filter(|l| l.live()) {
                listener
            } else {
                let listener = Arc::new(
                    Listener::bind(
                        network,
                        port,
                        self.network.tls.clone(),
                        self.provider.clone(),
                    )
                    .context("lan_interface_unavailable")?,
                );
                *guard = Arc::downgrade(&listener);
                listener
            }
        };
        let alias = Alias {
            claim: listener.reserve(&name.hostname, &self.registry, &entry.claim)?,
            listener,
        };
        let duration = Audience::LAN_DURATION;
        let expires_at =
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + duration.as_secs();
        let pairing = alias
            .claim
            .bind(invite.publication, Arc::new(app), Access::Paired)?
            .pair_lan(duration, self.issuer.public_anchor())?;
        let ad = alias
            .listener
            .advertise(&name.hostname)
            .context("mdns_unavailable")?;
        let id = Uuid::new_v4();
        self.drains
            .track(owner, invite.run, Some(id), pairing.receipt());
        self.network
            .workers
            .lock()
            .expect("mDNS workers")
            .push(Registration {
                owner,
                run: invite.run,
                share: id,
                binding: name.binding,
                worker: ad.worker(),
            });
        let dir = self.clone();
        let slot = certificate.slot.clone();
        let renewal = Renewal(tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(10)).await;
                if slot.renewal_due() {
                    let _ = slot.renew(&dir.issuer, &dir.provider).await;
                }
            }
        }));
        Ok(Share {
            status: Shared {
                certificate: None,
                id,
                run: invite.run,
                generation: invite.publication.run,
                service: invite.service,
                audience: Audience::Lan,
                url: name.url(port),
                expires_at: Some(expires_at),
                short_url: None,
                state: "announcing".to_owned(),
            },
            active: Some(Active {
                pairing,
                endpoint: Endpoint::Lan(Box::new(Lan {
                    ad,
                    alias,
                    _renewal: renewal,
                    _certificate: certificate,
                })),
            }),
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            pending: None,
        })
    }
}

impl Endpoint {
    fn short_url(&self) -> Option<String> {
        match self {
            Self::Lan(_) => None,
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            Self::Tailnet(route) => route.short_url(),
        }
    }

    fn readiness(&self) -> std::result::Result<(bool, Option<Status>), &'static str> {
        match self {
            Self::Lan(lan) => {
                if !lan.alias.listener.live() {
                    return Err("lan_interface_lost");
                }
                if let Some(reason) = lan.ad.failure() {
                    return Err(reason);
                }
                if !lan.ad.live() {
                    return Err("ended");
                }
                Ok((lan.ad.ready(), None))
            }
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            Self::Tailnet(alias) => alias.readiness().map(|status| (true, status)),
        }
    }
}

impl Share {
    /// Renew only from a complete and freshly verified local observation.
    /// Keep a small terminal status so the owner can diagnose failures after a grant ends.
    pub fn observe(&mut self, pulse: bool) -> Shared {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        if pulse && let Some(pending) = self.pending.as_mut() {
            match pending.progress() {
                Ok(None) => return self.status.clone(),
                Ok(Some(active)) => self.active = Some(active),
                Err(reason) => self.status.state = reason.into(),
            }
            self.pending = None;
        }
        if let Some(active) = &self.active {
            let readiness = active.endpoint.readiness().and_then(|ready| {
                let live = if pulse {
                    active.pairing.renew()
                } else {
                    active.pairing.live()
                };
                if !live { Err("ended") } else { Ok(ready) }
            });
            match readiness {
                Err(reason) => {
                    self.status.state = reason.into();
                    self.status.certificate = None;
                    self.status.short_url = None;
                    self.active = None;
                }
                Ok((true, certificate)) => {
                    self.status.state = "published".into();
                    self.status.certificate = certificate;
                    self.status.short_url = active.endpoint.short_url();
                }
                Ok((false, _)) => {}
            }
        }
        self.status.clone()
    }

    pub fn live(&self) -> bool {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        if self.pending.is_some() {
            return true;
        }
        self.active.is_some()
    }

    fn ready(&self) -> Result<&Pairing> {
        self.active
            .as_ref()
            .filter(|a| matches!(a.endpoint.readiness(), Ok((true, _))))
            .map(|a| &a.pairing)
            .context("share_unavailable")
    }

    pub fn visitors(&self) -> Result<Vec<Visitor>> {
        self.ready()?.visitors().context("share_unavailable")
    }

    pub async fn decide(&self, id: Uuid, decision: Decision) -> Result<()> {
        let visitor = self
            .visitors()?
            .into_iter()
            .find(|v| v.id == id)
            .context("visitor_changed")?;
        let owner = self.ready()?;
        match (decision, visitor.state) {
            (Decision::Approve, VisitorState::Requested) => {
                owner.approve(id).context("visitor_changed")
            }
            (Decision::Deny, VisitorState::Requested)
            | (Decision::Revoke, VisitorState::Approved | VisitorState::Active) => {
                owner.revoke(id).await.context("visitor_changed")
            }
            _ => anyhow::bail!("visitor_changed"),
        }
    }

    /// Drop the offer, credentials and listener together. The stream
    /// receipts and network registrations stay in the machine directory
    /// until all their respective owners have confirmed completion.
    pub fn end(&mut self) {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        {
            self.pending = None;
        }
        self.active = None;
        self.status.certificate = None;
        self.status.state = "drain_pending".into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unconfirmed_reset_survives_owner_drop_until_worker_completion() {
        let network = Network::default();
        let owner = Uuid::new_v4();
        let run = Uuid::new_v4();
        let share = Uuid::new_v4();
        let binding = Uuid::new_v4();
        let worker = Arc::new(());
        network.workers.lock().unwrap().push(Registration {
            owner,
            run,
            share,
            binding,
            worker: Arc::downgrade(&worker),
        });
        for _ in 0..3 {
            assert!(
                network
                    .require_idle(|w| w.owner == owner && w.run == run)
                    .is_err()
            );
            assert!(network.require_idle(|w| w.binding == binding).is_err());
            assert!(network.require_idle(|w| w.owner != owner).is_ok());
        }
        drop(worker);
        assert!(network.require_idle(|w| w.share == share).is_ok());
        assert!(network.workers.lock().unwrap().is_empty());
    }
}
