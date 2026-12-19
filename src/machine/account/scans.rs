//! A stalled checkout or listener lookup must not block another run's
//! renewal, the dashboard, or shutdown of the account runtime.
use super::{Account, Agent, Catalog, Item, Observation, PULSE_INTERVAL, policy};
use crate::ingress::lifetime::Deadline;
use anyhow::Result;
use std::{
    collections::HashMap,
    sync::{Arc, mpsc},
    thread,
};
use tokio::time::timeout;
use uuid::Uuid;

type Job = Box<dyn FnOnce() + Send>;

struct Worker {
    submit: mpsc::SyncSender<Job>,
    thread: thread::JoinHandle<()>,
}

/// A lookup may still be blocked after the owner finishes a stop. Check
/// the current owner and lease independently, without delaying a new pulse.
/// Reconciliation reopens the catalog under the workspace locks. Results
/// of expired listener scans are never used for recovery decisions.
#[derive(Default)]
pub(super) struct Recovery(HashMap<Uuid, thread::JoinHandle<()>>);

impl Recovery {
    pub(super) fn schedule(&mut self, agent: &Arc<Agent>, items: Vec<Item>, online: bool) {
        self.0.retain(|_, task| !task.is_finished());
        for item in items {
            let id = item.checkout.id;
            if self.0.contains_key(&id) || self.0.len() >= policy::MAX_RUNS {
                continue;
            }
            let runtime = tokio::runtime::Handle::current();
            let owner = agent.clone();
            // A filesystem call inside reconciliation can block too. Do
            // not put it in the runtime pool, which shutdown must join.
            match thread::Builder::new()
                .name("parcela-recovery".into())
                .spawn(move || {
                    if let Err(error) = runtime.block_on(owner.reconcile(item, online)) {
                        owner.routes.write().expect("routes").error = Some(error.to_string());
                    }
                }) {
                Ok(task) => {
                    self.0.insert(id, task);
                }
                Err(error) => agent.routes.write().expect("routes").error = Some(error.to_string()),
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Scans {
    idle: HashMap<Uuid, Worker>,
    stalled: HashMap<Uuid, thread::JoinHandle<()>>,
}

impl Scans {
    fn worker(&mut self, id: Uuid, pending: usize) -> Option<Worker> {
        if let Some(worker) = self.idle.remove(&id) {
            return Some(worker);
        }
        // Allow a full set of replacements even when removed checkouts
        // still have blocked lookups. Reserve existing workers first.
        if self.stalled.len() + self.idle.len() + pending >= 2 * policy::MAX_RUNS {
            return None;
        }
        // A blocking syscall cannot be cancelled. Keep it out of Tokio's
        // blocking pool, which the runtime joins on shutdown.
        let (submit, queue) = mpsc::sync_channel::<Job>(1);
        let thread = thread::Builder::new()
            .name("parcela-scan".into())
            .spawn(move || {
                while let Ok(job) = queue.recv() {
                    job();
                }
            })
            .ok()?;
        Some(Worker { submit, thread })
    }

    pub(super) async fn observations(
        &mut self,
        account: &Account,
    ) -> Result<(Vec<Observation>, Vec<Item>)> {
        let items = Catalog::open(account, false)?.all(true)?;
        let account = account.clone();
        self.collect(items, move |item| Agent::observe(&account, item))
            .await
    }

    pub(super) async fn collect<T: Send + 'static>(
        &mut self,
        items: Vec<Item>,
        observe: impl FnOnce(&Item) -> Result<Option<T>> + Clone + Send + 'static,
    ) -> Result<(Vec<T>, Vec<Item>)> {
        self.stalled.retain(|_, job| !job.is_finished());
        let deadline = Deadline::after(PULSE_INTERVAL / 2)?;
        // One inbox per pulse. Late results cannot renew, acknowledge
        // withdrawal or initiate reconciliation in a later pulse.
        let (send, mut ready) = tokio::sync::mpsc::channel(policy::MAX_RUNS);
        let mut pending = HashMap::new();
        let mut unresolved = Vec::new();
        for item in items {
            let id = item.checkout.id;
            if self.stalled.contains_key(&id)
                || pending.len() >= policy::MAX_RUNS
                || !deadline.live()
            {
                unresolved.push(item);
                continue;
            }
            let Some(worker) = self.worker(id, pending.len()) else {
                unresolved.push(item);
                continue;
            };
            let saved = item.clone();
            let send = send.clone();
            let observe = observe.clone();
            let job: Job = Box::new(move || {
                if !deadline.live() {
                    return;
                }
                let state = observe(&item);
                if deadline.live() {
                    let _ = send.try_send((item, state));
                }
            });
            if worker.submit.try_send(job).is_ok() {
                pending.insert(id, (worker, saved));
            } else {
                unresolved.push(saved);
            }
        }
        self.idle.clear();
        drop(send);
        let mut observations = Vec::new();
        while let Ok(Some((item, state))) = timeout(deadline.remaining(), ready.recv()).await {
            let id = item.checkout.id;
            self.idle
                .insert(id, pending.remove(&id).expect("scan worker").0);
            match state {
                Ok(Some(proof)) => observations.push(proof),
                _ => unresolved.push(item),
            }
        }
        // Close stalled workers' queues. Keep one slot per checkout even
        // across run changes until the underlying call actually returns.
        for (id, (worker, item)) in pending {
            self.stalled.insert(id, worker.thread);
            unresolved.push(item);
        }
        Ok((observations, unresolved))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        sync::{Arc, Mutex},
        time::Duration,
    };
    use tokio::time::interval;

    fn leases() -> Result<[Item; 3]> {
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let root = dir.path().canonicalize()?;
        let mut catalog = Catalog::fixture(&root)?;
        let mut register = |name: &str| -> Result<_> {
            let source = root.join(name);
            fs::create_dir(&source)?;
            fs::write(
                source.join("parcela.yaml"),
                "version: 1\nproject: demo\nservices:\n  worker: {command: 'echo hello'}\n",
            )?;
            let id = catalog.register(&source, Some(name))?.checkout.id;
            catalog.intent(id, Uuid::new_v4())?;
            catalog.get(id)
        };
        Ok([register("one")?, register("two")?, register("three")?])
    }

    #[tokio::test]
    async fn a_delayed_status_worker_only_hides_its_own_checkout() -> Result<()> {
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let state = dir.path().canonicalize()?;
        let mut machine = policy::tests::fixture();
        machine.accounts[0].fixture_state = Some(state.clone());
        let agent = Agent::new(machine.accounts[0].clone(), machine);
        let register = |name: &str| -> Result<Uuid> {
            let path = state.join(name);
            fs::create_dir(&path)?;
            fs::write(
                path.join("parcela.yaml"),
                "version: 1\nproject: demo\nservices:\n  worker: {command: 'echo hello'}\n",
            )?;
            super::super::register(&agent.account, &path, Some(name))
        };
        let blocked = register("a")?;
        let sibling = register("b")?;
        let (release, wait) = mpsc::channel();
        let (entered, ready) = mpsc::channel();
        {
            let mut pool = agent.status_reads.lock().await;
            let worker = pool.worker(blocked, 0).unwrap();
            // Occupy the read worker without altering the filesystem or
            // delaying the sibling's real report and checkout checks.
            worker
                .submit
                .send(Box::new(move || {
                    entered.send(()).unwrap();
                    let _ = wait.recv_timeout(Duration::from_secs(8));
                }))
                .unwrap();
            pool.idle.insert(blocked, worker);
        }
        ready.recv_timeout(Duration::from_secs(2))?;
        for _ in 0..2 {
            let state = timeout(Duration::from_secs(1), agent.list()).await??;
            assert_eq!(state[0]["workspace"], blocked.to_string());
            assert_eq!(state[0]["state"], "uncertain");
            assert!(
                state[0]["reason"]
                    .as_str()
                    .unwrap()
                    .starts_with("status_unavailable")
            );
            assert_eq!(state[1]["workspace"], sibling.to_string());
            assert_eq!(state[1]["state"], "stopped");
            assert_eq!(state[1]["checkout_state"], "verified");
        }
        release.send(())?;
        timeout(Duration::from_secs(2), async {
            while !agent.status_reads.lock().await.stalled[&blocked].is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        let state = agent.list().await?;
        assert_eq!(state[0]["state"], "stopped");
        assert_eq!(state[1]["state"], "stopped");
        Ok(())
    }

    #[test]
    fn shutdown_does_not_join_a_stalled_lookup() -> Result<()> {
        let [b, ..] = leases()?;
        let (release, wait) = mpsc::channel();
        let wait = Arc::new(Mutex::new(wait));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        let mut scans = Scans::default();
        runtime.block_on(scans.collect(vec![b], move |_| {
            wait.lock().unwrap().recv_timeout(Duration::from_secs(5))?;
            Ok(Some(()))
        }))?;
        let worker = scans.stalled.into_values().next().unwrap();
        drop(runtime);
        // The call is still blocked after shutdown. Let the worker exit.
        release.send(())?;
        worker.join().unwrap();
        Ok(())
    }

    #[test]
    fn stalled_lookup_cannot_delay_sibling_renewals_or_supply_late_evidence() -> Result<()> {
        let [a, mut b, c] = leases()?;
        let blocked = b.checkout.id;
        let original = b.lease;
        let (release, wait) = mpsc::channel();
        let wait = Arc::new(Mutex::new(wait));
        let (entered, calls) = mpsc::channel();
        let mut scans = Scans::default();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .max_blocking_threads(1)
            .build()?;
        runtime.block_on(async {
            let mut ticks = interval(PULSE_INTERVAL);
            let mut sibling_thread = None;
            for pulse in 0..4 {
                ticks.tick().await;
                let wait = wait.clone();
                let entered = entered.clone();
                // Simulate replacement of B's run, then removal of B and
                // admission of a different checkout while the lookup hangs.
                if pulse == 1 {
                    b.lease = Some(Uuid::new_v4());
                }
                let other = if pulse == 3 { &c } else { &b };
                let collect = scans.collect(vec![other.clone(), a.clone()], move |item| {
                    if item.checkout.id == blocked {
                        entered.send(item.lease)?;
                        wait.lock().unwrap().recv_timeout(Duration::from_secs(8))?;
                    }
                    Ok(Some((item.lease, pulse, thread::current().id())))
                });
                let (proofs, unresolved) = timeout(Duration::from_secs(1), collect).await??;
                if pulse == 3 {
                    assert!(unresolved.is_empty());
                } else {
                    assert_eq!(unresolved.len(), 1);
                    assert_eq!(unresolved[0].lease, b.lease);
                }
                assert_eq!(proofs.len(), if pulse == 3 { 2 } else { 1 });
                let (_, round, worker) = proofs.iter().find(|p| p.0 == a.lease).unwrap();
                assert_eq!(*round, pulse);
                assert_eq!(*sibling_thread.get_or_insert(*worker), *worker);
                assert_eq!(scans.stalled.len(), 1);
                // Control work still has access to the blocking pool.
                timeout(Duration::from_secs(1), tokio::task::spawn_blocking(|| ())).await??;
            }
            assert_eq!(calls.try_iter().collect::<Vec<_>>(), [original]);
            release.send(())?;
            timeout(Duration::from_secs(2), async {
                while !scans.stalled[&blocked].is_finished() {
                    tokio::task::yield_now().await;
                }
            })
            .await?;
            let (proofs, unresolved) = scans
                .collect(vec![a.clone(), b.clone(), c], move |i| {
                    if i.checkout.id == blocked {
                        return Ok(None);
                    }
                    if i.lease == a.lease {
                        return Ok(Some(i.lease));
                    }
                    anyhow::bail!("invalid listener evidence")
                })
                .await?;
            assert_eq!(proofs, [a.lease]);
            assert_eq!(unresolved.len(), 2);
            assert!(scans.stalled.is_empty());
            let (proofs, _) = scans
                .collect(vec![b.clone()], |i| Ok(Some(i.lease)))
                .await?;
            assert_eq!(proofs, [b.lease]);
            assert_ne!(b.lease, original);
            Ok(())
        })
    }
}
