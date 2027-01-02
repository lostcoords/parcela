//! Private per-user forwarding. Route handles never contain a URL or port.
//! Each connection proves both peer processes and the current control session.
#[cfg(test)]
mod latency;
mod local;

use super::{Agent, owner::Report};
use crate::{
    ingress::{LocalConnection, LocalRequest},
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
use local::{Local, Pending};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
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
    root: Arc<PathBuf>,
    report: Arc<Report>,
    generation: u64,
    listener: Arc<VerifiedListener>,
    health: String,
    lifetime: watch::Sender<()>,
    local: Arc<Local>,
}

impl Target {
    fn matches(&self, root: &std::path::Path, report: &Report, generation: u64) -> bool {
        self.root.as_ref() == root
            && self.generation == generation
            && self.report.owner == report.owner
            && self.report.lock == report.lock
    }
}

#[derive(Default)]
pub struct Routes {
    targets: HashMap<Uuid, Target>,
    // Status and dashboard reads are by run and service. Retain this
    // index across pulses instead of rebuilding it or scanning every run.
    services: HashMap<Uuid, BTreeMap<String, Uuid>>,
    closed: HashSet<Uuid>,
    pub last_ack: Option<u64>,
    pub dashboard: Option<Name>,
    pub error: Option<String>,
    pub shares: Vec<Shared>,
}

impl Routes {
    pub fn refresh(&mut self, observations: Vec<Observation>) -> (Vec<Run>, Vec<Withdrawal>) {
        let mut stale = std::mem::take(&mut self.targets);
        let mut known = std::mem::take(&mut self.services);
        self.targets.reserve(stale.len());
        self.services.reserve(known.len());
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
            let root = Arc::new(obs.root);
            let mut previous = known.remove(&run).unwrap_or_default();
            let mut services = BTreeMap::new();
            for (service, (binding, proof)) in obs.services {
                let old = previous
                    .remove(&service)
                    .and_then(|id| stale.remove(&id).map(|t| (id, t)))
                    .filter(|(_, t)| {
                        t.matches(&root, &report, obs.generation) && t.listener.same_binding(&proof)
                    });
                let (id, lifetime, health, local) = match old {
                    Some((id, t)) => (id, t.lifetime, t.health, t.local),
                    None => (
                        Uuid::new_v4(),
                        watch::channel(()).0,
                        "verifying".into(),
                        Arc::default(),
                    ),
                };
                bindings.insert(binding, id);
                services.insert(service, id);
                self.targets.insert(
                    id,
                    Target {
                        root: root.clone(),
                        report: report.clone(),
                        generation: obs.generation,
                        listener: Arc::new(proof),
                        health,
                        lifetime,
                        local,
                    },
                );
            }
            if !bindings.is_empty() {
                self.services.insert(run, services);
                runs.push(Run { run, bindings });
            }
        }
        self.closed.clear();
        (runs, withdrawals)
    }
    pub fn close(&mut self, run: Uuid) {
        self.closed.insert(run);
        if let Some(services) = self.services.remove(&run) {
            for id in services.into_values() {
                self.targets.remove(&id);
            }
        }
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
        let id = *self.services.get(&run)?.get(service)?;
        Some((id, self.targets.get(&id)?))
    }

    // The caller must revalidate these exact handles outside the route lock.
    pub(super) fn candidates(
        &self,
        root: &std::path::Path,
        report: &Report,
        generation: u64,
    ) -> BTreeMap<String, VerifiedListener> {
        self.services
            .get(&report.run)
            .into_iter()
            .flatten()
            .filter_map(|(name, id)| {
                let target = self.targets.get(id)?;
                target
                    .matches(root, report, generation)
                    .then(|| (name.clone(), (*target.listener).clone()))
            })
            .collect()
    }

    fn published_target(&self, run: Uuid, service: &str) -> Option<(Uuid, &Target)> {
        self.target(run, service).filter(|(_, t)| {
            self.edge_available() && t.health == "published" && t.report.publishable(&t.root)
        })
    }

    /// Services of this run with a current, acknowledged local route.
    pub(super) fn published_services(&self, run: Uuid) -> Vec<String> {
        self.services
            .get(&run)
            .into_iter()
            .flat_map(BTreeMap::keys)
            .filter(|service| self.published_target(run, service).is_some())
            .cloned()
            .collect()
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

    pub(super) fn timings(&self, run: Uuid, generation: u64, service: &str) -> Option<Arc<Local>> {
        let (_, t) = self.target(run, service)?;
        (t.generation == generation
            && self.edge_available()
            && t.health == "published"
            && ipc::fresh(t.report.observed))
        .then(|| t.local.clone())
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
        let Ok(identity) = ipc::peer(&stream) else {
            continue;
        };
        if identity.uid != agent.edge_uid {
            continue;
        }
        // The edge enforces stream admission. Bound this account's private
        // jobs too, with headroom for handshakes and draining connections.
        // A lower ceiling must never tear down work already in progress.
        // A local relay can retain one dedicated proof channel, even
        // during its short idle period. Dashboard capacity is separate.
        if jobs.len()
            >= 2 * (agent.stream_limit.load(Ordering::Relaxed).max(96)
                + crate::ingress::IDLE_UPSTREAMS)
                + crate::ingress::DASHBOARD_STREAMS
        {
            continue;
        }
        let agent = agent.clone();
        jobs.spawn(async move {
            let _result = dispatch(agent, stream, identity).await;
            #[cfg(test)]
            if let Err(error) = _result {
                eprintln!("fixture dispatch: {error:#}");
            }
        });
    }
}

async fn dispatch(agent: Arc<Agent>, mut stream: UnixStream, identity: ipc::Peer) -> Result<()> {
    let mut current = agent.link.watch();
    let peer = (*current.borrow_and_update()).context("no_edge_session")?;
    ensure!(identity == peer.identity, "edge_replaced");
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
                ensure!(open.local.is_none() && open.run.is_nil() && open.generation == 1, "wrong_dashboard_run");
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

async fn forward(
    agent: &Arc<Agent>,
    stream: &mut UnixStream,
    open: &Open,
    proof: Uuid,
) -> Result<()> {
    let (target, mut ended) = {
        let routes = agent.routes.read().expect("routes");
        let t = routes.binding(open)?;
        (
            Admission {
                listener: t.listener.clone(),
                root: t.root.clone(),
                local: t.local.clone(),
                agent: agent.clone(),
                open: *open,
            },
            t.lifetime.subscribe(),
        )
    };
    tokio::select! {
        biased;
        _ = ended.changed() => Ok(()),
        result = target.forward(stream, proof) => result,
    }
}

// These fields are fixed for a handle. Heartbeats replace its report,
// which must be read again on both sides of every listener check.
#[derive(Clone)]
struct Admission {
    listener: Arc<VerifiedListener>,
    root: Arc<PathBuf>,
    local: Arc<Local>,
    agent: Arc<Agent>,
    open: Open,
}

impl Admission {
    fn owner(&self) -> Result<()> {
        let report = self
            .agent
            .routes
            .read()
            .expect("routes")
            .binding(&self.open)?
            .report
            .clone();
        ensure!(report.publishable(&self.root), "owner_unavailable");
        Ok(())
    }

    async fn checks(
        self,
        stream: &mut UnixStream,
        proof: Uuid,
        id: Uuid,
        mut request: LocalRequest,
    ) -> Result<()> {
        loop {
            #[cfg(test)]
            latency::profile::record(
                "edge_to_service",
                crate::ingress::elapsed()?.saturating_sub(request.started),
            );
            #[cfg(test)]
            let mut timer = std::time::Instant::now();
            let current = self.clone();
            let pending = tokio::task::spawn_blocking(move || -> Result<_> {
                #[cfg(test)]
                latency::profile::lap(&mut timer, "worker_queue");
                let pending = Pending::dispatch(request)?;
                current.owner()?;
                #[cfg(test)]
                latency::profile::lap(&mut timer, "first_owner");
                current.local.check(id, &current.listener)?;
                #[cfg(test)]
                let mut timer = std::time::Instant::now();
                current.owner()?;
                #[cfg(test)]
                latency::profile::lap(&mut timer, "final_owner");
                Ok(pending)
            })
            .await??;
            self.agent
                .routes
                .read()
                .expect("routes")
                .binding(&self.open)?
                .local
                .begin(id, pending)?;
            stream.write_all(proof.as_bytes()).await?;
            // The next frame selects no destination. The original session,
            // publication and relay remain pinned until either side closes.
            request.started = match stream.read_u64().await {
                Ok(nanos) => Duration::from_nanos(nanos),
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(e) => return Err(e.into()),
            };
        }
    }

    async fn forward(self, stream: &mut UnixStream, proof: Uuid) -> Result<()> {
        let request = self.open.local;
        if let Some(request) = request
            && let LocalConnection::Check(id) = request.connection
        {
            return self.checks(stream, proof, id, request).await;
        }
        let before = self.clone();
        let after = self.clone();
        #[cfg(test)]
        let started = std::time::Instant::now();
        let (mut app, accepted, pending) = self
            .listener
            .connect_verified(
                move || {
                    let pending = request.map(Pending::dispatch).transpose()?;
                    before.owner()?;
                    Ok(pending)
                },
                move || after.owner(),
            )
            .await?;
        #[cfg(test)]
        latency::profile::record("new_connect_verified", started.elapsed());
        // An unchanged handle pins the owner, lock, generation and listener.
        self.agent
            .routes
            .read()
            .expect("routes")
            .binding(&self.open)?;
        if let Some((request, pending)) = request.zip(pending) {
            let id = match request.connection {
                LocalConnection::New(id) => id,
                _ => Uuid::new_v4(),
            };
            let relay = self.local.register(id, accepted)?;
            self.local.begin(id, pending)?;
            stream.write_all(proof.as_bytes()).await?;
            relay.copy(stream, &mut app).await?;
        } else {
            stream.write_all(proof.as_bytes()).await?;
            tokio::io::copy_bidirectional(stream, &mut app).await?;
        }
        Ok(())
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
