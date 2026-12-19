//! One ordered agent session per enrollment. The agent periodically sends
//! a complete set of verified capabilities. Omission withdraws a service.
//! Commands use durable run IDs so delayed cleanup cannot touch a new run.
use super::{
    Edge,
    directory::PrivateStream,
    protocol::{Action, Applied, Hello, Open, Purpose, Request, Response, Session, Welcome},
    store::{Allocation, Name},
};
use crate::{
    ingress::{Access, Lease, Publication},
    machine::{
        ipc,
        policy::{Account, Machine},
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
    task::{JoinSet, spawn_blocking},
    time::{MissedTickBehavior, interval, timeout},
};
use uuid::Uuid;

struct Published {
    run: Uuid,
    handle: Uuid,
    lease: Lease,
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

impl Agent {
    fn current(&self) -> Result<Arc<Machine>> {
        let machine = self.edge.policy.borrow().clone();
        ensure!(
            machine.account(self.account.uid)?.id == self.account.id,
            "account_changed"
        );
        Ok(machine)
    }

    async fn withdraw(&mut self, remove: impl Fn(&Uuid, &Published) -> bool) -> Result<()> {
        let mut drains = JoinSet::new();
        let ids: Vec<_> = self
            .live
            .iter()
            .filter_map(|(id, p)| remove(id, p).then_some(*id))
            .collect();
        for id in ids {
            if let Some(p) = self.live.remove(&id) {
                drains.spawn(p.lease.withdraw());
            }
        }
        let mut ok = true;
        while let Some(outcome) = drains.join_next().await {
            ok &= matches!(outcome, Ok(Ok(())));
        }
        ensure!(ok, "drain_pending");
        Ok(())
    }

    async fn apply(&mut self, req: Request) -> Result<Applied> {
        let machine = self.current()?;
        let store = self.edge.store.clone();
        let account = machine.account(self.account.uid)?.clone();
        let owner = account.id;
        let observed = req.observed;
        match req.action {
            Action::Prepare(plan) => {
                let allocation =
                    spawn_blocking(move || store.prepare(&machine, &account, &plan)).await??;
                self.current()?;
                for (name, _) in allocation.endpoints.values() {
                    self.edge.directory.load(
                        &self.current()?.account(self.account.uid)?.clone(),
                        name,
                        true,
                    )?;
                }
                self.runs.insert(allocation.run, allocation.clone());
                Ok(Applied::Allocation(allocation))
            }
            Action::Finish(run) | Action::Close(run) => {
                ensure!(!run.is_nil(), "invalid_run");
                self.withdraw(|_, p| p.run == run).await?;
                self.runs.remove(&run);
                if matches!(req.action, Action::Finish(_)) {
                    spawn_blocking(move || store.finish(owner, run)).await??;
                } else {
                    spawn_blocking(move || store.close(owner, run)).await??;
                }
                Ok(Applied::Done)
            }
            Action::Retire(workspace) => {
                let names = spawn_blocking(move || store.retire(owner, workspace)).await??;
                for name in names {
                    self.edge.directory.remove(name.binding);
                }
                Ok(Applied::Done)
            }
            Action::Pulse { dashboard, runs } => {
                ensure!(runs.len() <= account.max_runs, "run_quota_exceeded");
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
                            self.edge.directory.load(&account, name, true)?;
                        }
                        self.runs.insert(run, a);
                    }
                    let a = &self.runs[&run];
                    for (service, handle) in item.services {
                        let (name, _) =
                            a.endpoints.get(&service).context("service_not_reserved")?;
                        ensure!(
                            desired
                                .insert(name.binding, (run, u64::try_from(a.generation)?, handle))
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
                self.withdraw(|id, p| {
                    desired
                        .get(id)
                        .is_none_or(|(run, _, handle)| p.run != *run || p.handle != *handle)
                })
                .await?;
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
                            backend,
                            access,
                        )?;
                        self.live.insert(binding, Published { run, handle, lease });
                    }
                    states.insert(handle, "published".into());
                }
                let ready = dashboard
                    .filter(|id| states.get(id).is_some_and(|s| s == "published"))
                    .map(|_| self.dashboard.clone());
                Ok(Applied::Pulse {
                    dashboard: ready,
                    states,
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
        | "workspace_busy"
        | "run_not_reserved"
        | "stale_evidence"
        | "binding_changed"
        | "service_not_reserved"
        | "drain_pending"
        | "binding_retired"
        | "name_conflict") => code.to_string(),
        _ => "publication_rejected".to_owned(),
    }
}

async fn verify(account: &Account, proof: &str) -> Result<()> {
    let (account, proof) = (account.clone(), proof.to_owned());
    // Open Directory and local account files can both stall. Keep identity
    // resolution off the forwarding workers and fail closed on a timeout.
    timeout(
        Duration::from_millis(750),
        spawn_blocking(move || account.verify(&proof)),
    )
    .await??
}

pub async fn serve(mut stream: UnixStream, edge: Arc<Edge>, account: Account) -> Result<()> {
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
    verify(&account, &hello.proof).await?;
    let data_proof = match hello.purpose {
        Purpose::Check { challenge } => {
            // This is a read-only probe. In particular it must not displace
            // the current agent or allocate a dashboard for a new account.
            ensure!(!challenge.is_nil(), "empty_challenge");
            timeout(
                Duration::from_secs(1),
                ipc::send(&mut stream, &(challenge, policy.revision)),
            )
            .await??;
            return Ok(());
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
    ensure!(
        edge.connected.lock().expect("sessions").insert(account.id),
        "agent_connected"
    );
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
    agent.current()?;
    edge.directory
        .load(&agent.account, &agent.dashboard, true)?;
    let welcome = Welcome {
        dashboard: agent.dashboard.clone(),
        protocol: ipc::VERSION,
        session,
        revision: policy.revision,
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
                        verify(&agent.account, &hello.proof).await?;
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
        } else if matches!(req.action, Action::Pulse { .. }) {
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
