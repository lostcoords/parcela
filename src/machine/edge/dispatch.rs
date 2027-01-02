//! Installation-wide private dashboard dispatch. This is an in-process edge
//! API. The coordinator authenticates the OS account, verifies the private
//! listener, device and peer, and controls the owner invitation. No account
//! message or browser field can supply Proof, Session or Policy.
use super::{
    super::policy::{Machine, Tailnet},
    protocol::Session,
};
use anyhow::{Context, Result, ensure};
use database::{Database, Phase};
use parcela_browser::{Binding, Peer, Scope, Status};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    num::NonZeroU64,
    path::Path,
    sync::{Arc, Mutex, Weak},
};
use uuid::Uuid;

mod database;
#[cfg(test)]
mod tests;

const MAX_MONITORS: usize = 4096;
const MAX_DEVICES: usize = 32;

fn identifier(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Only a validated installation can supply dashboard authorization IDs.
/// The machine revision alone cannot reveal grants withdrawn while offline.
#[derive(Clone, PartialEq, Eq)]
pub struct Policy {
    installation: Uuid,
    edge_uid: u32,
    revision: i64,
    tailnet: String,
    device: String,
    fqdn: String,
    // Includes disabled accounts until the installer explicitly replaces
    // their already retired enrollment. A dashboard withdrawal alone must
    // never make its peer available to a second account.
    enrollments: BTreeSet<Uuid>,
    grants: BTreeMap<Uuid, Uuid>,
}

impl Policy {
    pub fn new(machine: &Machine, policy: &Tailnet) -> Result<Self> {
        machine.validate()?;
        ensure!(
            machine.tailnet.as_ref() == Some(policy),
            "dashboard_not_permitted"
        );
        let device = &policy.device;
        // Validate the pin even when the final dashboard grant was removed.
        Scope::new(machine.id, machine.id, &device.tailnet, &device.fqdn)?;
        Ok(Self {
            installation: machine.id,
            edge_uid: machine.edge_uid,
            revision: machine.revision.try_into()?,
            tailnet: device.tailnet.clone(),
            device: device.node.clone(),
            fqdn: device.fqdn.clone(),
            enrollments: machine.accounts.iter().map(|a| a.id).collect(),
            grants: policy.dashboard.grants().clone(),
        })
    }

    fn scope(&self, enrollment: Uuid) -> Result<Scope> {
        Ok(Scope::new(
            self.installation,
            enrollment,
            &self.tailnet,
            &self.fqdn,
        )?)
    }
}

/// The transport needs its numeric peer ID for cold-start monitoring.
/// Retain this only in protected edge state. Never send it to an account.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Monitor {
    pub id: NonZeroU64,
    pub node: String,
    pub user: NonZeroU64,
}

/// Construct inside the edge from the verified transport and the server
/// session chosen for this request. There is intentionally no Deserialize.
#[derive(Clone, PartialEq, Eq)]
pub struct Proof {
    monitor: Monitor,
    peer: Peer,
}

impl Proof {
    pub fn verified(monitor: Monitor, peer: &Peer) -> Result<Self> {
        ensure!(
            monitor.node == peer.node() && monitor.user.get() == peer.user(),
            "wrong_peer"
        );
        Ok(Self {
            monitor,
            peer: peer.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Monitoring {
    /// Clean prior shutdown. Re-arm even offline owners before admission.
    Restore,
    /// Unobserved changes are possible. Explicit reconciliation is required.
    Interrupted,
    Ready,
    Stopped,
}

struct Live {
    session: Uuid,
    lease: Weak<()>,
    reconciled: bool,
    pending: HashMap<String, Proof>,
}

struct State {
    database: Database,
    policy: Policy,
    monitoring: Monitoring,
    epoch: Option<Uuid>,
    channels: HashMap<Uuid, Live>,
}

impl State {
    fn stop(&mut self) {
        self.channels.clear();
        self.monitoring = Monitoring::Stopped;
    }

    fn run<T>(shared: &Mutex<Self>, operation: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let mut state = shared
            .lock()
            .map_err(|_| anyhow::anyhow!("dispatch_unavailable"))?;
        ensure!(state.monitoring != Monitoring::Stopped, "dispatch_stopped");
        if let Err(error) = state.database.check() {
            state.stop();
            return Err(error);
        }
        let result = operation(&mut state);
        // A failed disk write or commit has an unknown outcome. No cached
        // route or prior session may survive until the store is reopened.
        if result
            .as_ref()
            .is_err_and(|e| e.is::<rusqlite::Error>() || e.is::<std::io::Error>())
        {
            state.stop();
        }
        result
    }

    fn ready(&self) -> Result<()> {
        ensure!(
            self.monitoring == Monitoring::Ready,
            "monitor_restore_required"
        );
        Ok(())
    }

    fn suspend(&mut self, binding: &Binding) -> Result<()> {
        self.database.suspend(&self.policy, binding)?;
        if let Some(channel) = self.channels.get_mut(&binding.scope().enrollment()) {
            channel.pending.remove(binding.node());
        }
        Ok(())
    }
}

/// One owner process. Clones share the same SQLite writer and monitor state.
/// Run these synchronous operations off the async request threads.
#[derive(Clone)]
pub struct Registry(Arc<Mutex<State>>);

impl Registry {
    /// Only the dedicated edge may initialize a provisioned private directory.
    pub fn initialize(dir: &Path, policy: Policy) -> Result<Self> {
        Self::start(dir, policy, true)
    }

    /// Never create a missing store or recover by clearing its contents.
    pub fn open(dir: &Path, policy: Policy) -> Result<Self> {
        Self::start(dir, policy, false)
    }

    fn start(dir: &Path, policy: Policy, create: bool) -> Result<Self> {
        let (database, interrupted) = Database::open(dir, &policy, create)?;
        Ok(Self(Arc::new(Mutex::new(State {
            database,
            policy,
            epoch: None,
            channels: HashMap::new(),
            monitoring: if interrupted {
                Monitoring::Interrupted
            } else {
                Monitoring::Restore
            },
        }))))
    }

    pub fn monitoring(&self) -> Monitoring {
        self.0.lock().map_or(Monitoring::Stopped, |s| s.monitoring)
    }

    /// Every device an owner paired with their dashboard, and that owner.
    pub fn paired(&self) -> Result<Vec<(Uuid, Monitor)>> {
        State::run(&self.0, |s| {
            s.ready()?;
            s.database.paired(&s.policy)
        })
    }

    /// Include every active peer, even when its agent is offline.
    pub fn monitors(&self) -> Result<Vec<Monitor>> {
        State::run(&self.0, |s| s.database.monitors(&s.policy))
    }

    fn confirm_monitors(&self, restored: &[Monitor], expected: Monitoring) -> Result<()> {
        State::run(&self.0, |s| {
            ensure!(
                s.monitoring == expected && restored.len() <= MAX_MONITORS,
                "wrong_monitor_state"
            );
            let actual = s.database.monitors(&s.policy)?;
            ensure!(
                actual.len() == restored.len()
                    && actual.iter().collect::<BTreeSet<_>>() == restored.iter().collect(),
                "incomplete_monitor_restore"
            );
            s.monitoring = Monitoring::Ready;
            Ok(())
        })
    }

    pub fn restore_monitors(&self, restored: &[Monitor]) -> Result<()> {
        self.confirm_monitors(restored, Monitoring::Restore)
    }

    /// After a gap, require a deliberate decision from the trusted coordinator.
    /// Recheck identities, suspend losses and re-arm the remaining monitors first.
    pub fn reconcile_gap(&self, restored: &[Monitor]) -> Result<()> {
        self.confirm_monitors(restored, Monitoring::Interrupted)
    }

    pub fn interrupt(&self) -> Result<()> {
        State::run(&self.0, |s| {
            s.channels.clear();
            s.monitoring = Monitoring::Interrupted;
            Ok(())
        })
    }

    /// Call only after admission has stopped, losses have been handled and
    /// the device has shut down cleanly. Dropping a registry never marks clean.
    pub fn shutdown(&self) -> Result<()> {
        State::run(&self.0, |s| {
            s.ready()?;
            s.stop();
            s.database.mark_clean()
        })
    }

    pub fn sync_policy(&self, next: Policy) -> Result<()> {
        State::run(&self.0, |s| {
            if next != s.policy {
                if let Err(error) = s.database.sync_policy(&next) {
                    s.stop();
                    return Err(error);
                }
                let prior = &s.policy.grants;
                s.channels.retain(|id, _| {
                    next.grants
                        .get(id)
                        .is_some_and(|grant| prior.get(id) == Some(grant))
                });
                s.policy = next;
            }
            Ok(())
        })
    }

    /// Invalidate the outstanding approval for this transport incarnation.
    /// Session and stream cancellation belongs to the coordinator.
    pub fn transport_lost(&self, monitor: &Monitor, incarnation: NonZeroU64) -> Result<()> {
        State::run(&self.0, |s| {
            for live in s.channels.values_mut() {
                if live.pending.get(&monitor.node).is_some_and(|proof| {
                    &proof.monitor == monitor && proof.peer.incarnation() == incarnation.get()
                }) {
                    live.pending.remove(&monitor.node);
                }
            }
            Ok(())
        })
    }

    /// Match the exact monitored identity. Preserve the reservation until
    /// the owner has also erased the credential, even with no live channel.
    pub fn identity_lost(&self, monitor: &Monitor) -> Result<Option<Binding>> {
        State::run(&self.0, |s| {
            let Some(slot) = s.database.get(&s.policy, &monitor.node)? else {
                return Ok(None);
            };
            ensure!(slot.monitor == *monitor, "wrong_peer");
            s.suspend(&slot.binding)?;
            Ok(Some(slot.binding))
        })
    }

    /// The ID and session come from the server-side authenticated agent.
    pub fn attach(&self, enrollment: Uuid, session: Session) -> Result<Channel> {
        State::run(&self.0, |s| {
            s.ready()?;
            ensure!(
                s.policy.grants.contains_key(&enrollment)
                    && !session.id.is_nil()
                    && !session.epoch.is_nil()
                    && s.epoch.is_none_or(|e| e == session.epoch)
                    && !s.channels.values().any(|c| c.session == session.id)
                    && s.channels
                        .get(&enrollment)
                        .is_none_or(|c| c.lease.strong_count() == 0),
                "account_channel_unavailable"
            );
            s.epoch = Some(session.epoch);
            let lease = Arc::new(());
            s.channels.insert(
                enrollment,
                Live {
                    session: session.id,
                    lease: Arc::downgrade(&lease),
                    reconciled: false,
                    pending: HashMap::new(),
                },
            );
            Ok(Channel {
                registry: Arc::downgrade(&self.0),
                enrollment,
                session,
                lease,
            })
        })
    }

    /// Use only after verifying the listener, origin and live peer. None is
    /// unassigned. A blocked reservation must never fall through to pairing.
    pub fn lookup(&self, tailnet: &str, monitor: &Monitor) -> Result<Option<Uuid>> {
        State::run(&self.0, |s| {
            s.ready()?;
            ensure!(
                tailnet == s.policy.tailnet && identifier(&monitor.node),
                "wrong_control_peer"
            );
            let Some(slot) = s.database.get(&s.policy, &monitor.node)? else {
                ensure!(!s.database.contains_id(monitor.id)?, "wrong_control_peer");
                return Ok(None);
            };
            let owner = slot.binding.scope().enrollment();
            ensure!(
                slot.phase == Phase::Active
                    && slot.monitor == *monitor
                    && s.policy.grants.contains_key(&owner)
                    && s.channels
                        .get(&owner)
                        .is_some_and(|c| c.reconciled && c.lease.strong_count() != 0),
                "dispatch_unavailable"
            );
            Ok(Some(owner))
        })
    }
}

/// Keep this handle only in the authenticated agent task. Dropping it
/// immediately closes dispatch without changing any durable reservations.
pub struct Channel {
    registry: Weak<Mutex<State>>,
    enrollment: Uuid,
    session: Session,
    lease: Arc<()>,
}

impl Channel {
    fn run<T>(
        &self,
        ready: bool,
        operation: impl FnOnce(&mut Database, &Policy, &mut Live) -> Result<T>,
    ) -> Result<T> {
        let registry = self.registry.upgrade().context("dispatch_unavailable")?;
        State::run(&registry, |s| {
            s.ready()?;
            let channel = s
                .channels
                .get_mut(&self.enrollment)
                .context("account_disconnected")?;
            ensure!(
                channel.lease.ptr_eq(&Arc::downgrade(&self.lease))
                    && (!ready || channel.reconciled),
                "account_reconciliation_required"
            );
            operation(&mut s.database, &s.policy, channel)
        })
    }

    fn check(&self, policy: &Policy, binding: &Binding, proof: &Proof) -> Result<()> {
        ensure!(
            binding.scope() == &policy.scope(self.enrollment)?
                && proof.peer.epoch() == self.session.id
                && proof.peer.tailnet() == policy.tailnet
                && proof.peer.node() == binding.node()
                && proof.peer.user() == binding.user(),
            "wrong_control_authority"
        );
        Ok(())
    }

    /// Return only the authenticated enrollment's protected bindings.
    pub fn snapshot(&self) -> Result<Vec<Binding>> {
        self.run(false, |db, p, _| {
            Ok(db
                .account(p, self.enrollment)?
                .into_iter()
                .map(|s| s.binding)
                .collect())
        })
    }

    /// Match the account store's inventory before use. Never promote an
    /// interrupted approval. Return closed bindings for explicit resolution.
    pub fn reconcile(&self, local: &[Status]) -> Result<Vec<Binding>> {
        self.run(false, |db, p, channel| {
            channel.reconciled = false;
            channel.pending.clear();
            let closed = db.reconcile(p, self.enrollment, local)?;
            channel.reconciled = true;
            Ok(closed)
        })
    }

    /// Reserve after the edge verifies the current peer for the exact
    /// invitation. An expected binding requires prior explicit suspension.
    pub fn stage(
        &self,
        proof: &Proof,
        expected: Option<&Binding>,
        next: &Binding,
    ) -> Result<Binding> {
        self.run(true, |db, p, channel| {
            self.check(p, next, proof)?;
            db.stage(p, &proof.monitor, expected, next)?;
            channel.pending.insert(next.node().into(), proof.clone());
            Ok(next.clone())
        })
    }

    /// The authoritative account writer has confirmed a durable activation.
    /// The original transport incarnation and channel must still be live.
    pub fn activate(&self, proof: &Proof, binding: &Binding) -> Result<()> {
        self.run(true, |db, p, channel| {
            self.check(p, binding, proof)?;
            ensure!(
                channel.pending.get(binding.node()) == Some(proof),
                "approval_expired"
            );
            db.activate(p, binding)?;
            channel.pending.remove(binding.node());
            Ok(())
        })
    }

    pub fn verify(&self, proof: &Proof, binding: &Binding) -> Result<Binding> {
        self.run(true, |db, p, _| {
            self.check(p, binding, proof)?;
            let slot = db.get(p, binding.node())?.context("binding_unavailable")?;
            ensure!(
                slot.phase == Phase::Active
                    && slot.monitor == proof.monitor
                    && slot.binding == *binding,
                "binding_unavailable"
            );
            Ok(slot.binding)
        })
    }

    /// Durable local suspension comes first. Accept a retry after a lost
    /// detach reply or a local-only interrupted registration. Never change
    /// a replacement or reveal another account's ownership.
    pub fn detach(&self, binding: &Binding, previous: Option<&Binding>) -> Result<Option<Monitor>> {
        ensure!(
            previous.is_none_or(|old| binding.replaces(old)),
            "invalid_replacement"
        );
        self.run(true, |db, p, channel| {
            ensure!(
                binding.scope() == &p.scope(self.enrollment)?,
                "wrong_account"
            );
            let Some(slot) = db
                .get(p, binding.node())?
                .filter(|slot| slot.binding.scope().enrollment() == self.enrollment)
            else {
                return Ok(None);
            };
            ensure!(
                slot.binding == *binding || previous == Some(&slot.binding),
                "binding_changed"
            );
            db.suspend(p, &slot.binding)?;
            channel.pending.remove(binding.node());
            db.unbind(p, &slot.binding)?;
            Ok(Some(slot.monitor))
        })
    }

    pub fn suspend(&self, binding: &Binding) -> Result<()> {
        self.run(true, |db, p, channel| {
            ensure!(
                binding.scope() == &p.scope(self.enrollment)?,
                "wrong_account"
            );
            db.suspend(p, binding)?;
            channel.pending.remove(binding.node());
            Ok(())
        })
    }

    /// Release only after durable local suspension, before deleting the
    /// local record. A lost reply leaves the account able to retry.
    /// Credential digests stay retired even after the node is released.
    pub fn unbind(&self, binding: &Binding) -> Result<Monitor> {
        self.run(true, |db, p, _| {
            ensure!(
                binding.scope() == &p.scope(self.enrollment)?,
                "wrong_account"
            );
            let monitor = db
                .get(p, binding.node())?
                .context("binding_unavailable")?
                .monitor;
            db.unbind(p, binding)?;
            Ok(monitor)
        })
    }
}
