//! One ordered agent session per enrollment. The agent periodically sends
//! a complete set of verified capabilities. Omission withdraws a service.
//! Commands use durable run IDs so delayed cleanup cannot touch a new run.
use super::{
    Edge,
    directory::{PrivateStream, Share},
    protocol::{Action, Applied, Hello, Open, Purpose, Request, Response, Session, Welcome},
    store::{Allocation, Name},
};
use crate::{
    ingress::{Access, Lease, Publication},
    machine::{
        ipc,
        policy::{Account, MAX_RUNS, Machine},
    },
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{
    net::UnixStream,
    sync::{OwnedSemaphorePermit, Semaphore},
    task::spawn_blocking,
    time::{MissedTickBehavior, interval, timeout},
};
use uuid::Uuid;

mod sharing;

struct Published {
    run: Uuid,
    handle: Uuid,
    lease: Lease,
    backend: Arc<PrivateStream>,
    share: Option<Box<Share>>,
}

pub(super) struct Online {
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    session: Session,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    peer: ipc::Peer,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    proof: Uuid,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    alive: tokio::sync::watch::Sender<()>,
}

struct Agent {
    edge: Arc<Edge>,
    account: Account,
    session: Session,
    peer: ipc::Peer,
    data_proof: Uuid,
    dashboard: Name,
    runs: HashMap<Uuid, Allocation>,
    live: HashMap<Uuid, Published>,
}

impl Drop for Agent {
    fn drop(&mut self) {
        // Drop all leases before allowing a successor to publish.
        self.live.clear();
        self.edge
            .connected
            .lock()
            .expect("sessions")
            .remove(&self.account.id);
    }
}

// Reserve against the latest policy after a potentially slow identity
// or database lookup. Keep the guard until the directory has a quota
// that a subsequent reload can resize.
fn reserve_current(
    policy: &tokio::sync::watch::Sender<Arc<Machine>>,
    verified: &Account,
    reserve: impl FnOnce(&Account) -> Result<()>,
) -> Result<u64> {
    let current = policy.borrow();
    let account = current.account(verified.uid)?;
    ensure!(account.id == verified.id, "account_changed");
    reserve(account)?;
    Ok(current.revision)
}

impl Agent {
    fn reserve(&self, name: &Name) -> Result<u64> {
        reserve_current(&self.edge.policy, &self.account, |owner| {
            self.edge.directory.load(owner, name, true)?;
            Ok(())
        })
    }

    fn current(&self) -> Result<Arc<Machine>> {
        let machine = self.edge.policy.borrow().clone();
        ensure!(
            machine.account(self.account.uid)?.id == self.account.id,
            "account_changed"
        );
        Ok(machine)
    }

    async fn apply(&mut self, req: Request) -> Result<Applied> {
        let machine = self.current()?;
        ensure!(machine.revision == req.revision, "policy_changed");
        let store = self.edge.store.clone();
        let account = machine.account(self.account.uid)?.clone();
        let owner = account.id;
        let observed = req.observed;
        match req.action {
            Action::Sharing(action) => self.sharing(&machine, action).await,
            Action::Prepare(plan) => {
                let allocation =
                    spawn_blocking(move || store.prepare(&machine, &account, &plan)).await??;
                self.current()?;
                for (name, _) in allocation.endpoints.values() {
                    self.reserve(name)?;
                }
                // A short name is a convenience. It can't stop a launch.
                let _ = self.edge.shorten().await;
                self.runs.insert(allocation.run, allocation.clone());
                Ok(Applied::Allocation(allocation))
            }
            Action::Finish(run) | Action::Close(run) => {
                ensure!(!run.is_nil(), "invalid_run");
                self.live.retain(|_, p| p.run != run);
                self.runs.remove(&run);
                if matches!(req.action, Action::Finish(_)) {
                    // A failed advertisement remains fenced independently of
                    // the stopped local process and its port reservation.
                    self.edge.directory.drains.require_idle(owner, run, None)?;
                    spawn_blocking(move || store.finish(owner, run)).await??;
                } else {
                    spawn_blocking(move || store.close(owner, run)).await??;
                    self.confirm_withdrawal(run, None).await?;
                }
                Ok(Applied::Done)
            }
            Action::Reservations => {
                let names = spawn_blocking(move || store.reservations(&machine, owner)).await??;
                Ok(Applied::Reservations(names))
            }
            Action::Retirement(workspace) => {
                let review =
                    spawn_blocking(move || store.retirement(&machine, owner, workspace)).await??;
                Ok(Applied::Retirement(review))
            }
            Action::Retire { workspace, digest } => {
                let (review, bindings) =
                    spawn_blocking(move || store.retire(&machine, owner, workspace, &digest))
                        .await??;
                for binding in bindings {
                    self.edge.directory.remove(binding);
                }
                let _ = self.edge.shorten().await;
                Ok(Applied::Retirement(review))
            }
            Action::Pulse { dashboard, runs } => {
                // Prepare enforces the current limit before allocating a
                // run. A reduced limit must not evict existing allocations
                // or block the dashboard needed to stop them. Keep the
                // frame bounded and verify each run against this account.
                ensure!(runs.len() <= MAX_RUNS, "run_quota_exceeded");
                let mut desired = HashMap::new();
                if let Some(handle) = dashboard {
                    desired.insert(self.dashboard.binding, (Uuid::nil(), 1, handle));
                }
                let mut seen = HashSet::new();
                for item in runs {
                    let run = item.run;
                    ensure!(!run.is_nil() && seen.insert(run), "invalid_run");
                    if !self.runs.contains_key(&run) {
                        let store = store.clone();
                        let a = spawn_blocking(move || store.allocation(owner, run)).await??;
                        self.current()?;
                        for (name, _) in a.endpoints.values() {
                            self.reserve(name)?;
                        }
                        self.runs.insert(run, a);
                    }
                    let a = &self.runs[&run];
                    ensure!(
                        item.bindings.len() <= a.endpoints.len(),
                        "service_not_reserved"
                    );
                    for (binding, handle) in item.bindings {
                        ensure!(
                            a.endpoints
                                .values()
                                .any(|(name, _)| name.binding == binding),
                            "service_not_reserved"
                        );
                        ensure!(
                            desired
                                .insert(binding, (run, u64::try_from(a.generation)?, handle))
                                .is_none(),
                            "duplicate_binding"
                        );
                    }
                }
                let mut handles = HashSet::new();
                ensure!(
                    desired
                        .values()
                        .all(|(_, _, id)| !id.is_nil() && handles.insert(*id)),
                    "invalid_handle"
                );
                // Lease and alias Drop close admission immediately. The next
                // receipt snapshot confirms the individual stream drains.
                self.live.retain(|id, p| {
                    desired
                        .get(id)
                        .is_some_and(|(run, _, handle)| p.run == *run && p.handle == *handle)
                });
                self.current()?;
                ensure!(ipc::fresh(observed), "stale_evidence");
                let mut states = BTreeMap::new();
                for (binding, (run, generation, handle)) in desired {
                    let entry = self.edge.directory.get(owner, binding)?;
                    if entry.slot.current().is_none() {
                        self.live.remove(&binding);
                        states.insert(handle, "certificate_unavailable".into());
                        continue;
                    }
                    if !self.live.get(&binding).is_some_and(|p| p.lease.renew()) {
                        self.live.remove(&binding);
                        let revision = self.edge.revision.fetch_add(1, Ordering::Relaxed);
                        let backend = Arc::new(PrivateStream::new(
                            &account,
                            self.peer,
                            self.data_proof,
                            Open {
                                local: None,
                                protocol: ipc::VERSION,
                                session: self.session,
                                handle,
                                run,
                                generation,
                            },
                            entry.slot,
                        ));
                        let access = if run.is_nil() {
                            Access::Dashboard
                        } else {
                            Access::Local
                        };
                        let lease = entry.claim.bind(
                            Publication {
                                run: generation,
                                revision,
                            },
                            backend.clone(),
                            access,
                        )?;
                        self.edge
                            .directory
                            .drains
                            .track(owner, run, None, lease.receipt());
                        self.live.insert(
                            binding,
                            Published {
                                run,
                                handle,
                                lease,
                                backend,
                                share: None,
                            },
                        );
                    }
                    states.insert(handle, "published".into());
                }
                let ready = dashboard
                    .filter(|id| states.get(id).is_some_and(|s| s == "published"))
                    .map(|_| self.dashboard.clone());
                Ok(Applied::Pulse {
                    dashboard: ready,
                    states,
                    shares: self.shares(),
                    draining: self.edge.directory.drains.pending(owner),
                })
            }
        }
    }
}

fn public_error(error: &anyhow::Error) -> String {
    // Diagnostics are deliberately independent of OS/SQL strings and
    // private fields. A failed request cannot echo an enrollment proof.
    match error.to_string().as_str() {
        code @ ("account_changed"
        | "account_disabled"
        | "maintenance_in_progress"
        | "policy_changed"
        | "run_quota_exceeded"
        | "port_quota_exceeded"
        | "name_quota_exceeded"
        | "invalid_service_label"
        | "no_free_backend_ports"
        | "stale_or_changed_run"
        | "workspace_retired"
        | "reservations_changed"
        | "workspace_busy"
        | "run_not_reserved"
        | "stale_evidence"
        | "binding_changed"
        | "service_not_reserved"
        | "drain_pending"
        | "binding_retired"
        | "lan_not_permitted"
        | "tailnet_not_permitted"
        | "tailnet_withdrawal_failed"
        | "tailnet_withdrawal_pending"
        | "service_approval_required"
        | "device_unavailable"
        | "lan_certificate_unavailable"
        | "lan_interface_unavailable"
        | "lan_interface_lost"
        | "mdns_unavailable"
        | "mdns_withdrawal_pending"
        | "share_quota_exceeded"
        | "unshare_required"
        | "share_unavailable"
        | "visitor_changed"
        | "name_conflict") => code.to_string(),
        _ => "publication_rejected".to_owned(),
    }
}

/// A timeout cannot cancel an OS directory lookup. Keep its enrollment
/// slot and global budget charged until the blocking worker really returns.
pub(super) struct Verification {
    account: Arc<OwnedSemaphorePermit>,
    workers: Arc<Semaphore>,
}
impl Verification {
    pub(super) fn new(account: OwnedSemaphorePermit, workers: Arc<Semaphore>) -> Self {
        Self {
            account: Arc::new(account),
            workers,
        }
    }

    async fn verify(&self, account: &Account, proof: &str) -> Result<()> {
        let (account, proof) = (account.clone(), proof.to_owned());
        self.lookup(move || account.verify(&proof)).await
    }

    async fn lookup(&self, work: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
        let account = self.account.clone();
        timeout(Duration::from_millis(750), async {
            let permit = self.workers.clone().acquire_owned().await?;
            spawn_blocking(move || {
                let _held = (permit, account);
                work()
            })
            .await?
        })
        .await?
    }
}

pub(super) async fn serve(
    mut stream: UnixStream,
    edge: Arc<Edge>,
    account: Account,
    identity: Verification,
) -> Result<()> {
    let peer = ipc::peer(&stream)?;
    ensure!(peer.uid == account.uid, "wrong_peer");
    let hello: Hello = timeout(Duration::from_secs(2), ipc::read(&mut stream)).await??;
    let policy = edge.policy.borrow().clone();
    ensure!(
        hello.protocol == ipc::VERSION
            && hello.installation == policy.id
            && hello.account == account.id
            && policy.account(account.uid)? == &account,
        "incompatible_agent"
    );
    identity.verify(&account, &hello.proof).await?;
    let data_proof = match hello.purpose {
        Purpose::Check { challenge } => {
            // This is a read-only probe. In particular it must not displace
            // the current agent or allocate a dashboard for a new account.
            ensure!(!challenge.is_nil(), "empty_challenge");
            let reply = super::health::diagnose(&edge, &policy, account.id, challenge).await;
            ensure!(
                edge.policy.borrow().revision == policy.revision,
                "policy_changed"
            );
            timeout(Duration::from_secs(1), ipc::send(&mut stream, &reply)).await??;
            return Ok(());
        }
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        Purpose::Control {
            session,
            data_proof,
        } => {
            ensure!(
                policy
                    .tailnet
                    .as_ref()
                    .is_some_and(|t| t.dashboard.contains(&account.id)),
                "dashboard_disabled"
            );
            let mut parent = edge
                .connected
                .lock()
                .expect("sessions")
                .get(&account.id)
                .filter(|a| a.session == session && a.peer == peer && a.proof == data_proof)
                .context("dashboard_parent_lost")?
                .alive
                .subscribe();
            return tokio::select! {
                biased;
                _=parent.changed()=>Ok(()),
                result=edge.device.attach(account.id,stream)=>result,
            };
        }
        Purpose::Serve { data_proof } => data_proof,
    };
    ensure!(!data_proof.is_nil(), "missing_agent_proof");
    let session = Session {
        epoch: edge.epoch,
        id: Uuid::new_v4(),
    };
    let owner = account.clone();
    let store = edge.store.clone();
    let dashboard = spawn_blocking(move || store.dashboard(&owner)).await??;
    {
        let mut connected = edge.connected.lock().expect("sessions");
        ensure!(!connected.contains_key(&account.id), "agent_connected");
        connected.insert(
            account.id,
            Online {
                #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
                session,
                #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
                peer,
                #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
                proof: data_proof,
                #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
                alive: tokio::sync::watch::channel(()).0,
            },
        );
    }
    let mut agent = Agent {
        edge: edge.clone(),
        account,
        session,
        peer,
        data_proof,
        dashboard,
        runs: HashMap::new(),
        live: HashMap::new(),
    };
    let revision = agent.reserve(&agent.dashboard)?;
    let welcome = Welcome {
        dashboard: agent.dashboard.clone(),
        protocol: ipc::VERSION,
        session,
        revision,
    };
    timeout(Duration::from_secs(1), ipc::send(&mut stream, &welcome)).await??;
    let mut seq = 0u64;
    let mut replies = std::collections::VecDeque::new();
    let mut checks = interval(Duration::from_millis(500));
    checks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut policy = edge.policy.subscribe();
    loop {
        let req = {
            let frame = timeout(Duration::from_secs(6), ipc::read::<Request>(&mut stream));
            tokio::pin!(frame);
            loop {
                tokio::select! {
                    result=&mut frame=>break result??,
                    _=checks.tick()=> {
                        identity.verify(&agent.account, &hello.proof).await?;
                        agent.live.retain(|id,_|edge.directory.get(agent.account.id,*id).is_ok_and(|entry|entry.slot.current().is_some()));
                    },
                    result=policy.changed()=>{result?;agent.current()?;}
                }
            }
        };
        seq = seq.checked_add(1).context("sequence")?;
        if req.session != session
            || req.sequence != seq
            || req.operation.is_nil()
            || !ipc::fresh(req.observed)
        {
            bail!("stale_request");
        }
        let operation = req.operation;
        let snapshot = agent.current()?;
        // Keep the session guard until a blocking mutation has really
        // completed. Timing out a JoinHandle would detach the DB write
        // and allow a replacement agent to race a delayed release.
        let result = if req.revision != snapshot.revision {
            Err("policy_changed".into())
        } else if matches!(req.action, Action::Pulse { .. } | Action::Sharing(_)) {
            // Visitors contain ephemeral codes, and a prior share may have
            // been revoked. Never retain or replay either in the reply cache.
            agent.apply(req).await.map_err(|e| public_error(&e))
        } else {
            let digest = crate::machine::policy::digest(&serde_json::to_vec(&req.action)?);
            if let Some((_, saved, reply)) = replies.iter().find(|(id, _, _)| *id == operation) {
                ensure!(*saved == digest, "operation_changed");
                Clone::clone(reply)
            } else {
                let result = agent.apply(req).await.map_err(|e| public_error(&e));
                if replies.len() >= 32 {
                    replies.pop_front();
                }
                replies.push_back((operation, digest, result.clone()));
                result
            }
        };
        let revision = agent.current()?.revision;
        timeout(
            Duration::from_secs(1),
            ipc::send(
                &mut stream,
                &Response {
                    operation,
                    revision,
                    result,
                },
            ),
        )
        .await??;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn cold_dashboard_reservation_uses_the_revision_after_proof_lookup() -> Result<()> {
        let mut next = crate::machine::policy::tests::fixture();
        let policy = tokio::sync::watch::channel(Arc::new(next.clone())).0;
        let caller = next.accounts[0].clone();
        // The handshake pauses for the directory lookup. There is no
        // quota to resize when the new policy takes effect.
        next.revision += 1;
        next.accounts[0].streams = 1;
        policy.send_replace(Arc::new(next.clone()));
        let revision = reserve_current(&policy, &caller, |account| {
            assert_eq!(account.streams, 1);
            Ok(())
        })?;
        assert_eq!(revision, next.revision);
        next.accounts[0].id = Uuid::new_v4();
        next.revision += 1;
        policy.send_replace(Arc::new(next));
        assert!(reserve_current(&policy, &caller, |_| panic!("replaced account")).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_timed_out_lookup_cannot_recycle_its_slot_or_starve_other_accounts() -> Result<()> {
        let slots = Arc::new(Semaphore::new(1));
        let other = Arc::new(Semaphore::new(1));
        let workers = Arc::new(Semaphore::new(2));
        let alice = Verification::new(slots.clone().try_acquire_owned()?, workers.clone());
        let (release, block) = mpsc::channel();
        let (started, entered) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            alice
                .lookup(move || {
                    let _ = started.send(());
                    block.recv_timeout(Duration::from_secs(5))?;
                    Ok(())
                })
                .await
        });
        entered.await?;
        assert!(task.await?.is_err());
        for _ in 0..100 {
            assert!(slots.clone().try_acquire_owned().is_err());
        }
        assert_eq!(workers.available_permits(), 1);
        let bob = Verification::new(other.try_acquire_owned()?, workers.clone());
        bob.lookup(|| Ok(())).await?;
        timeout(Duration::from_secs(1), spawn_blocking(|| ())).await??;
        release.send(())?;
        let _slot = timeout(Duration::from_secs(1), slots.acquire()).await??;
        assert_eq!(workers.available_permits(), 2);
        Ok(())
    }
}
