//! Authorize a private dashboard request using only the verified device
//! connection, installed owner and live, authenticated agent channel.
//! Credentials never select a target. The authorized target must also
//! match the issuer of the specific browser challenge or session.
mod browser;
mod checks;

use super::{
    dispatch::{self, Channel, Monitor, Proof, Registry},
    protocol::Session,
};
use crate::ingress::issuer::Slot;
use crate::machine::{
    control::{
        Agent, Answer, Check, Delivery, PairingClaim, PairingClaims, PairingMethod, Reply, Request,
        Visitor, Welcome,
    },
    ipc,
    policy::digest,
};
use anyhow::{Context, Result, bail, ensure};
use parcela_browser::{Binding, Scope};
use parcela_tsnet::{Authority, Binding as PeerId, Device, LossReason};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::UnixStream,
    sync::{Semaphore, watch},
    task::spawn_blocking,
    time::timeout,
};
use uuid::Uuid;

const UNAVAILABLE: &str = "control_unavailable";
const SHORT: Duration = Duration::from_secs(2);

/// Only the trusted edge provides this implementation. Keep blocking SDK
/// calls off the HTTP and installation control loops.
pub trait Network: Send + Sync + 'static {
    fn recheck(&self, authority: &Authority) -> Result<()>;
    fn forget(&self, peer: &PeerId) -> Result<()>;
    fn restore(&self, peer: &PeerId, registry: &Registry) -> Result<()>;
}

impl Network for Device {
    fn recheck(&self, authority: &Authority) -> Result<()> {
        Ok(Device::recheck(self, authority)?)
    }
    fn forget(&self, peer: &PeerId) -> Result<()> {
        Ok(self.forget_control(peer)?)
    }
    fn restore(&self, peer: &PeerId, registry: &Registry) -> Result<()> {
        match self.restore_control(peer) {
            Ok(()) => return Ok(()),
            Err(e) if e.code() == "peer_denied" => {}
            Err(e) => return Err(e.into()),
        }
        // An armed but offline peer also returns peer_denied. Only a
        // matching, ordered loss proves that the monitor was installed.
        // Commit every earlier event before acknowledging that event.
        loop {
            let loss = self.loss()?.context("missing_control_loss")?;
            let identity = &loss.authority.binding;
            let owner = monitor(identity);
            match loss.reason {
                LossReason::IdentityLost => {
                    registry.identity_lost(&owner)?;
                }
                LossReason::TransportLost => {
                    registry.transport_lost(&owner, loss.authority.incarnation)?
                }
            }
            self.acknowledge(&loss)?;
            if identity == peer {
                return Ok(());
            }
        }
    }
}

fn monitor(peer: &PeerId) -> Monitor {
    Monitor {
        id: peer.id,
        node: peer.node.clone(),
        user: peer.user,
    }
}

fn transport(peer: Monitor) -> PeerId {
    PeerId {
        id: peer.id,
        node: peer.node,
        user: peer.user,
    }
}

struct Invitation {
    session: Session,
    id: Uuid,
    ends: u64,
    selected: Option<(Uuid, PairingMethod)>,
    claims: Option<PairingClaims>,
    code_attempts: u8,
    compared: bool,
    previous: Option<Binding>,
}

struct Ticket {
    session: Session,
    verified: Authority,
    visitor: Visitor,
    retired: watch::Sender<()>,
    pairing_challenge: Option<String>,
    login_challenge: Option<String>,
    sessions: VecDeque<String>,
}

struct Account {
    channel: Channel,
    session: Session,
    rpc: Agent,
    limit: Arc<Semaphore>,
    reconciled: AtomicBool,
}

#[derive(Default)]
struct Live {
    invitation: Option<Invitation>,
    accounts: HashMap<Uuid, Weak<Account>>,
    tickets: HashMap<Uuid, Ticket>,
    abandoned: Vec<PeerId>,
}

impl Live {
    fn invited_account(&self) -> Result<Arc<Account>> {
        let invite = self.invitation.as_ref().context(UNAVAILABLE)?;
        self.accounts
            .values()
            .filter_map(Weak::upgrade)
            .find(|account| account.session == invite.session && account.rpc.live())
            .context(UNAVAILABLE)
    }

    fn active(&self, session: Session) -> bool {
        self.accounts
            .values()
            .filter_map(Weak::upgrade)
            .any(|a| a.session == session && a.rpc.live())
    }

    fn ticket(&self, session: Session, id: Uuid) -> Result<&Ticket> {
        self.tickets
            .get(&id)
            .filter(|t| t.session == session)
            .context(UNAVAILABLE)
    }

    fn close(&mut self, session: Session) {
        if self
            .invitation
            .as_ref()
            .is_some_and(|i| i.session == session)
            && let Some(id) = self.cancel()
        {
            self.abandoned.push(id);
        }
        self.tickets.retain(|_, ticket| ticket.session != session);
    }

    fn expire(&mut self) -> Result<Option<PeerId>> {
        let now = ipc::stamp()?;
        if self
            .invitation
            .as_ref()
            .is_some_and(|i| now >= i.ends || !self.active(i.session))
        {
            return Ok(self.cancel());
        }
        Ok(None)
    }

    fn cancel(&mut self) -> Option<PeerId> {
        let invitation = self.invitation.take()?;
        let (selected, _) = invitation.selected?;
        if invitation.previous.is_some() {
            self.tickets.get_mut(&selected)?.pairing_challenge = None;
            return None;
        }
        Some(self.tickets.remove(&selected)?.verified.binding)
    }
}

/// A new broker is required when the device or its installed policy
/// changes. A watch sender belongs to exactly one admitted peer incarnation.
pub struct Broker {
    pub(super) slot: Slot,
    installation: Uuid,
    tailnet: String,
    fqdn: String,
    edge: Uuid,
    registry: Registry,
    network: Arc<dyn Network>,
    live: Mutex<Live>,
    workers: Arc<Semaphore>,
}

impl Broker {
    pub fn start(
        installation: Uuid,
        edge: Uuid,
        device: &parcela_tsnet::Identity,
        registry: Registry,
        network: Arc<dyn Network>,
        slot: Slot,
    ) -> Result<Arc<Self>> {
        ensure!(
            !installation.is_nil() && !edge.is_nil(),
            "invalid_control_installation"
        );
        for item in registry.monitors()? {
            network.restore(&transport(item), &registry)?;
        }
        // Offline monitors remain armed and identity losses have already
        // suspended their exact reservations before admission can start.
        let monitors = registry.monitors()?;
        match registry.monitoring() {
            dispatch::Monitoring::Restore => registry.restore_monitors(&monitors)?,
            // Reconcile only after every active, pinned monitor was
            // independently verified and armed by this device instance.
            dispatch::Monitoring::Interrupted => registry.reconcile_gap(&monitors)?,
            _ => bail!("invalid_control_recovery"),
        }
        Ok(Arc::new(Self {
            slot,
            installation,
            edge,
            tailnet: device.tailnet.clone(),
            fqdn: device.fqdn.clone(),
            registry,
            network,
            live: Mutex::default(),
            workers: Arc::new(Semaphore::new(12)),
        }))
    }

    pub fn devices(&self) -> Result<std::collections::HashSet<(Uuid, String)>> {
        Ok(self
            .registry
            .paired()?
            .into_iter()
            .map(|(owner, peer)| {
                let name =
                    crate::ingress::tailnet::device(&self.tailnet, &peer.node, peer.user.get());
                (owner, name)
            })
            .collect())
    }

    fn live(&self) -> Result<std::sync::MutexGuard<'_, Live>> {
        self.live.lock().map_err(|_| anyhow::anyhow!(UNAVAILABLE))
    }

    pub fn attached(&self, owner: Uuid) -> bool {
        self.live
            .try_lock()
            .ok()
            .and_then(|live| live.accounts.get(&owner).and_then(Weak::upgrade))
            .is_some_and(|a| a.rpc.live() && a.reconciled.load(Ordering::Acquire))
    }

    fn forget_if_free(&self, peer: PeerId) -> Result<()> {
        let state = self.live()?;
        // Never remove monitoring for an approved, staged or unavailable
        // binding. Only an explicitly unassigned peer may be forgotten.
        if !state.tickets.values().any(|t| t.verified.binding == peer)
            && matches!(
                self.registry.lookup(&self.tailnet, &monitor(&peer)),
                Ok(None)
            )
        {
            // SDK refuses to forget an unacknowledged loss. A loss
            // coordinator retries after transport loss, and identity loss
            // removes the monitor itself. Never restart unrelated users.
            let _ = self.network.forget(&peer);
        }
        Ok(())
    }

    pub fn expire(&self) -> Result<()> {
        let abandoned = std::mem::take(&mut self.live()?.abandoned);
        for peer in abandoned {
            self.forget_if_free(peer)?;
        }
        let unused = self.live()?.expire()?;
        if let Some(unused) = unused {
            self.forget_if_free(unused)?;
        }
        Ok(())
    }

    pub async fn attach(self: Arc<Self>, owner: Uuid, mut stream: UnixStream) -> Result<()> {
        let session = Session {
            epoch: self.edge,
            id: Uuid::new_v4(),
        };
        let registry = self.registry.clone();
        let (channel, bindings) = spawn_blocking(move || {
            let channel = registry.attach(owner, session)?;
            let bindings = channel.snapshot()?;
            Ok::<_, anyhow::Error>((channel, bindings))
        })
        .await??;
        let welcome = Welcome {
            session,
            scope: Scope::new(self.installation, owner, &self.tailnet, &self.fqdn)?,
            bindings,
        };
        timeout(SHORT, ipc::send(&mut stream, &welcome)).await??;
        let (rpc, server) = Agent::pair();
        let account = Arc::new(Account {
            channel,
            session,
            rpc,
            limit: Arc::new(Semaphore::new(8)),
            reconciled: AtomicBool::new(false),
        });
        self.live()?
            .accounts
            .insert(owner, Arc::downgrade(&account));
        let _close = Connected {
            broker: self.clone(),
            session,
            owner,
        };
        let handler = self.clone();
        server
            .run(stream, move |request: Check| {
                let handler = handler.clone();
                let account = account.clone();
                async move {
                    let Ok(permit) = handler.workers.clone().try_acquire_owned() else {
                        return Answer::Denied;
                    };
                    spawn_blocking(move || {
                        let _permit = permit;
                        handler.check(&account, request).unwrap_or(Answer::Denied)
                    })
                    .await
                    .unwrap_or(Answer::Denied)
                }
            })
            .await
    }

    pub fn after_acknowledgement(&self, loss: &parcela_tsnet::Loss) -> Result<()> {
        if loss.reason == LossReason::TransportLost {
            self.forget_if_free(loss.authority.binding.clone())?;
        }
        Ok(())
    }

    /// Suspend a lost identity before acknowledging the transport event.
    /// An offline account reconciles its private record on next attach.
    pub async fn loss(self: &Arc<Self>, authority: &Authority, reason: LossReason) -> Result<()> {
        let broker = self.clone();
        let authority = authority.clone();
        let updates = spawn_blocking(move || {
            let peer = monitor(&authority.binding);
            let lost = match reason {
                LossReason::IdentityLost => broker.registry.identity_lost(&peer)?,
                LossReason::TransportLost => {
                    broker
                        .registry
                        .transport_lost(&peer, authority.incarnation)?;
                    None
                }
            };
            let mut live = broker.live()?;
            let mut updates = Vec::new();
            if let Some(binding) = lost
                && let Some(account) = live
                    .accounts
                    .get(&binding.scope().enrollment())
                    .and_then(Weak::upgrade)
            {
                updates.push((account, Delivery::Retire(binding)));
            }
            let revoked = live
                .tickets
                .iter()
                .filter(|(_, t)| {
                    t.verified == authority
                        || (reason == LossReason::IdentityLost
                            && t.verified.binding == authority.binding)
                })
                .map(|(id, _)| *id)
                .collect::<Vec<_>>();
            for id in revoked {
                let Some(ticket) = live.tickets.remove(&id) else {
                    continue;
                };
                if live
                    .invitation
                    .as_ref()
                    .is_some_and(|i| i.visitor() == Some(id))
                {
                    live.invitation = None;
                }
                if let Some(account) = live
                    .accounts
                    .values()
                    .filter_map(Weak::upgrade)
                    .find(|a| a.session == ticket.session)
                {
                    updates.push((account, Delivery::Disconnect(ticket.visitor)));
                }
            }
            Ok::<_, anyhow::Error>(updates)
        })
        .await??;
        for (account, delivery) in updates {
            // The persistent gate or peer incarnation is already closed.
            // A missing acknowledgement cannot reopen it.
            let _ = account.rpc.call(delivery, SHORT).await;
        }
        Ok(())
    }
}

struct Connected {
    broker: Arc<Broker>,
    session: Session,
    owner: Uuid,
}

impl Drop for Connected {
    fn drop(&mut self) {
        if let Ok(mut live) = self.broker.live() {
            live.close(self.session);
            if live
                .accounts
                .get(&self.owner)
                .and_then(Weak::upgrade)
                .is_none_or(|a| a.session == self.session)
            {
                live.accounts.remove(&self.owner);
            }
        }
    }
}
