//! A stalled checkout or listener lookup must not block another run's
//! renewal, the dashboard, or shutdown of the account runtime.
use super::{Account, Agent, Catalog, Item, Observation, PULSE_INTERVAL, policy};
use crate::ingress::lifetime::Deadline;
use anyhow::Result;
use std::{collections::HashMap, sync::mpsc, thread};
use tokio::time::timeout;
use uuid::Uuid;

type Job = Box<dyn FnOnce() + Send>;

struct Worker {
    submit: mpsc::SyncSender<Job>,
    thread: thread::JoinHandle<()>,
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
        for item in items {
            if pending.len() >= policy::MAX_RUNS || !deadline.live() {
                break;
            }
            let id = item.checkout.id;
            if self.stalled.contains_key(&id) || pending.contains_key(&id) {
                continue;
            }
            let Some(worker) = self.worker(id, pending.len()) else {
                continue;
            };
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
                pending.insert(id, worker);
            }
        }
        self.idle.clear();
        drop(send);
        let mut observations = Vec::new();
        let mut unresolved = Vec::new();
        while let Ok(Some((item, state))) = timeout(deadline.remaining(), ready.recv()).await {
            let id = item.checkout.id;
            self.idle
                .insert(id, pending.remove(&id).expect("scan worker"));
            match state {
                Ok(Some(proof)) => observations.push(proof),
                _ => unresolved.push(item),
            }
        }
        // Close stalled workers' queues. Keep one slot per checkout even
        // across run changes until the underlying call actually returns.
        self.stalled
            .extend(pending.into_iter().map(|(id, w)| (id, w.thread)));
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
                assert!(unresolved.is_empty());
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
