//! Private per-user forwarding. Route handles never contain a URL or port.
//! Each connection proves both peer processes and the current control session.
use super::{Agent, owner::Report};
use crate::{
    machine::{
        edge::{
            protocol::{Open, Run, Shared},
            store::Name,
        },
        ipc,
    },
    process::VerifiedListener,
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::{UnixListener, UnixStream},
    sync::watch,
    task::JoinSet,
    time::timeout,
};
use uuid::Uuid;

pub struct Observation {
    pub root: PathBuf,
    pub report: Report,
    pub generation: u64,
    pub services: BTreeMap<String, (Uuid, VerifiedListener)>,
}

type Withdrawal = (Uuid, PathBuf, Uuid);

struct Target {
    service: String,
    root: PathBuf,
    report: Arc<Report>,
    generation: u64,
    listener: Arc<VerifiedListener>,
    health: String,
    lifetime: watch::Sender<()>,
}

#[derive(Default)]
pub struct Routes {
    targets: HashMap<Uuid, Target>,
    closed: HashSet<Uuid>,
    pub last_ack: Option<u64>,
    pub dashboard: Option<Name>,
    pub error: Option<String>,
    pub shares: Vec<Shared>,
}

impl Routes {
    pub fn refresh(&mut self, observations: Vec<Observation>) -> (Vec<Run>, Vec<Withdrawal>) {
        let mut stale = std::mem::take(&mut self.targets);
        let mut known = HashMap::new();
        for (id, t) in &stale {
            known.insert((t.report.run, t.service.clone()), *id);
        }
        let mut runs = Vec::new();
        let mut withdrawals = Vec::new();
        for obs in observations {
            // Scans run outside the publication lock. A stop can commit
            // while a sibling is still scanning, or a proof can expire.
            if self.closed.contains(&obs.report.run) || !ipc::fresh(obs.report.observed) {
                continue;
            }
            if let Some(id) = obs.report.withdrawal {
                withdrawals.push((obs.report.run, obs.root.join("withdrawn.json"), id));
            }
            let mut bindings = BTreeMap::new();
            let report = Arc::new(obs.report);
            let run = report.run;
            for (service, (binding, proof)) in obs.services {
                let old = known
                    .remove(&(run, service.clone()))
                    .and_then(|id| stale.remove(&id).map(|t| (id, t)))
                    .filter(|(_, t)| {
                        t.generation == obs.generation
                            && t.report.owner == report.owner
                            && t.report.lock == report.lock
                            && t.listener.same_binding(&proof)
                    });
                let (id, lifetime, health) = match old {
                    Some((id, t)) => (id, t.lifetime, t.health),
                    None => (Uuid::new_v4(), watch::channel(()).0, "verifying".into()),
                };
                bindings.insert(binding, id);
                self.targets.insert(
                    id,
                    Target {
                        service,
                        root: obs.root.clone(),
                        report: report.clone(),
                        generation: obs.generation,
                        listener: Arc::new(proof),
                        health,
                        lifetime,
                    },
                );
            }
            if !bindings.is_empty() {
                runs.push(Run { run, bindings });
            }
        }
        self.closed.clear();
        (runs, withdrawals)
    }
    pub fn close(&mut self, run: Uuid) {
        self.closed.insert(run);
        self.targets.retain(|_, t| t.report.run != run);
        self.shares.retain(|s| s.run != run);
    }
    pub fn applied(
        &mut self,
        ack: u64,
        dashboard: Option<Name>,
        states: BTreeMap<Uuid, String>,
        shares: Vec<Shared>,
    ) {
        self.shares = shares;
        self.dashboard = dashboard;
        self.last_ack = Some(ack);
        self.error = None;
        for (id, t) in &mut self.targets {
            t.health = states
                .get(id)
                .cloned()
                .unwrap_or_else(|| "not_published".into());
        }
    }
    pub fn lost(&mut self, error: &str) {
        self.closed.clear();
        self.shares.clear();
        self.last_ack = None;
        self.dashboard = None;
        self.error = Some(error.into());
    }
    fn target(&self, run: Uuid, service: &str) -> Option<(Uuid, &Target)> {
        self.targets
            .iter()
            .find(|(_, t)| t.report.run == run && t.service == service)
            .map(|(id, t)| (*id, t))
    }

    fn published_target(&self, run: Uuid, service: &str) -> Option<(Uuid, &Target)> {
        self.target(run, service).filter(|(_, t)| {
            self.edge_available() && t.health == "published" && t.report.publishable(&t.root)
        })
    }

    pub fn handle(&self, run: Uuid, service: &str) -> Result<Uuid> {
        self.published_target(run, service)
            .map(|(id, _)| id)
            .context("service_not_ready")
    }
    pub fn published(&self, run: Uuid, service: &str, pid: u32) -> bool {
        self.published_target(run, service)
            .and_then(|(_, t)| t.report.children.get(service)?.identity.as_ref())
            .is_some_and(|i| i.pid == pid && i.alive())
    }
    pub fn edge_available(&self) -> bool {
        self.last_ack
            .is_some_and(|t| ipc::stamp().is_ok_and(|now| now >= t && now - t <= 2000))
    }

    // The disk report can have advanced since the last routing scan.
    // Compare it to the proof forward() will actually use. The same binding
    // may span many heartbeats, so the two timestamps need not be equal.
    pub(super) fn state(&self, report: &Report, service: &str, generation: u64) -> (&str, u64) {
        if !self.edge_available() {
            return ("edge_unavailable", 0);
        }
        let Some((_, t)) = self.target(report.run, service) else {
            return ("not_published", 0);
        };
        if !ipc::fresh(t.report.observed)
            || t.generation != generation
            || t.report.owner != report.owner
            || t.report.lock != report.lock
            || report.replacing.as_deref() == Some(service)
            || report
                .children
                .get(service)
                .and_then(|c| c.listener.as_ref())
                != Some(t.listener.stamp())
        {
            return ("verifying", 0);
        }
        (
            t.health.as_str(),
            t.report.observed.min(self.last_ack.unwrap_or(0)),
        )
    }

    fn binding(&self, open: &Open) -> Result<&Target> {
        let target = self.targets.get(&open.handle).context("binding_changed")?;
        ensure!(
            target.report.run == open.run && target.generation == open.generation,
            "wrong_run"
        );
        Ok(target)
    }
}

pub async fn serve(agent: Arc<Agent>, data: UnixListener) -> Result<()> {
    let mut jobs = JoinSet::new();
    loop {
        let (stream, _) = data.accept().await?;
        while jobs.try_join_next().is_some() {}
        if ipc::check(&stream, agent.edge_uid).is_err() {
            continue;
        }
        // The edge enforces stream admission. Bound this account's private
        // jobs too, with headroom for handshakes and draining connections.
        // A lower ceiling must never tear down work already in progress.
        if jobs.len() >= agent.stream_limit.load(Ordering::Relaxed).max(96) + 8 {
            continue;
        }
        let agent = agent.clone();
        jobs.spawn(async move {
            let _ = dispatch(agent, stream).await;
        });
    }
}

async fn dispatch(agent: Arc<Agent>, mut stream: UnixStream) -> Result<()> {
    let mut current = agent.link.watch();
    let peer = (*current.borrow_and_update()).context("no_edge_session")?;
    ensure!(ipc::peer(&stream)? == peer.identity, "edge_replaced");
    let open: Open = timeout(Duration::from_secs(2), ipc::read(&mut stream)).await??;
    ensure!(
        open.protocol == ipc::VERSION && open.session == peer.session,
        "wrong_session"
    );
    tokio::select! {
        biased;
        _ = current.changed() => Ok(()),
        result = async {
            if open.handle == agent.dashboard_handle {
                ensure!(open.run.is_nil() && open.generation == 1, "wrong_dashboard_run");
                stream.write_all(peer.proof.as_bytes()).await?;
                return super::dashboard::connection(agent, stream).await;
            }
            let result = forward(&agent, &mut stream, &open, peer.proof).await;
            let retired = !agent.routes.read().expect("routes").targets.contains_key(&open.handle);
            if retired {
                // The application socket is already gone. Keep this private
                // channel silent until the edge processes the withdrawal so
                // it sees cancellation (503) before upstream EOF (502).
                drop(agent.publications.lock().await);
            }
            result
        } => result,
    }
}

async fn forward(agent: &Agent, stream: &mut UnixStream, open: &Open, proof: Uuid) -> Result<()> {
    let (listener, root, report, mut ended) = {
        let routes = agent.routes.read().expect("routes");
        let t = routes.binding(open)?;
        (
            t.listener.clone(),
            t.root.clone(),
            t.report.clone(),
            t.lifetime.subscribe(),
        )
    };
    tokio::select! {
        biased;
        _ = ended.changed() => Ok(()),
        result = async {
            ensure!(report.publishable(&root), "owner_unavailable");
            let mut app = listener.connect().await?;
            // Re-read only under the original handle. It survives a refresh
            // solely for an unchanged owner, lock, generation and listener.
            let latest = agent.routes.read().expect("routes").binding(open)?.report.clone();
            ensure!(latest.publishable(&root), "owner_changed");
            stream.write_all(proof.as_bytes()).await?;
            tokio::io::copy_bidirectional(stream, &mut app).await?;
            Ok(())
        } => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::account::Phase;
    use serde_json::json;

    #[test]
    fn stop_and_stale_evidence_suppress_only_their_own_withdrawals() -> Result<()> {
        let observed = ipc::stamp()?;
        let scan = |run: Uuid, observed: u64| -> Result<Observation> {
            Ok(Observation {
                root: PathBuf::from(run.to_string()),
                report: serde_json::from_value(json!({
                    "run": run, "observed": observed, "phase": Phase::Ready,
                    "owner": {"pid": 10, "boot": "test", "birth": 1},
                    "lock": {"device": 1, "inode": 2},
                    "reached_ready": true, "waiting": [], "children": {},
                    "withdrawal": Uuid::new_v4()
                }))?,
                generation: 1,
                services: BTreeMap::new(),
            })
        };
        let closed = Uuid::new_v4();
        let sibling = Uuid::new_v4();
        let observations = vec![
            scan(closed, observed)?,
            scan(sibling, observed)?,
            scan(Uuid::new_v4(), u64::MAX)?,
        ];
        let mut routes = Routes::default();
        routes.close(closed);
        let (_, withdrawals) = routes.refresh(observations);
        assert_eq!(withdrawals.len(), 1);
        assert_eq!(withdrawals[0].0, sibling);
        assert!(routes.closed.is_empty());
        Ok(())
    }
}
