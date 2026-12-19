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
    collections::{BTreeMap, HashMap},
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
    pub last_ack: Option<u64>,
    pub dashboard: Option<Name>,
    pub error: Option<String>,
    pub shares: Vec<Shared>,
}

impl Routes {
    pub fn refresh(&mut self, observations: Vec<Observation>) -> Vec<Run> {
        let mut stale = std::mem::take(&mut self.targets);
        let mut known = HashMap::new();
        for (id, t) in &stale {
            known.insert((t.report.run, t.service.clone()), *id);
        }
        let mut runs = Vec::new();
        for obs in observations {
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
        runs
    }
    pub fn close(&mut self, run: Uuid) {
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
        self.shares.clear();
        self.last_ack = None;
        self.dashboard = None;
        self.error = Some(error.into());
    }
    pub fn handle(&self, run: Uuid, service: &str) -> Result<Uuid> {
        ensure!(self.state(run, service) == "published", "service_not_ready");
        self.targets
            .iter()
            .find(|(_, t)| {
                t.report.run == run && t.service == service && t.report.publishable(&t.root)
            })
            .map(|(id, _)| *id)
            .context("service_not_ready")
    }
    pub fn published(&self, run: Uuid, service: &str, pid: u32) -> bool {
        self.state(run, service) == "published"
            && self.targets.values().any(|t| {
                t.report.run == run
                    && t.service == service
                    && t.report.publishable(&t.root)
                    && t.report
                        .children
                        .get(service)
                        .and_then(|c| c.identity.as_ref())
                        .is_some_and(|i| i.pid == pid && i.alive())
            })
    }
    pub fn edge_available(&self) -> bool {
        self.last_ack
            .is_some_and(|t| ipc::stamp().is_ok_and(|now| now >= t && now - t <= 2000))
    }

    pub fn state(&self, run: Uuid, service: &str) -> &str {
        if !self.edge_available() {
            return "edge_unavailable";
        }
        self.targets
            .values()
            .find(|t| t.report.run == run && t.service == service)
            .map_or("not_published", |t| t.health.as_str())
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
        let t = routes
            .targets
            .get(&open.handle)
            .context("binding_changed")?;
        ensure!(
            t.report.run == open.run && t.generation == open.generation,
            "wrong_run"
        );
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
            ensure!(report.publishable(&root), "owner_changed");
            stream.write_all(proof.as_bytes()).await?;
            tokio::io::copy_bidirectional(stream, &mut app).await?;
            Ok(())
        } => result,
    }
}
