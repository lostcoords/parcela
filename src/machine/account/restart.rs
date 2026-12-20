//! A restart request is for one live supervisor and one named service.
//! A successor may adopt a registered child but cannot replay the action.
use super::{Agent, Catalog, Launch, Phase, Report, catalog, ipc, owner};
use crate::{
    environment::supervisor::{Supervisor, restart::Restart},
    process::Identity,
    state::private::{self, Lock},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: Uuid,
    owner: Identity,
    run: Uuid,
    service: String,
    issued: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Outcome {
    id: Uuid,
    result: Result<u32, String>,
}

fn outcome(root: &Path, id: Uuid) -> Result<Option<Outcome>> {
    Ok(catalog::optional::<Outcome>(&root.join("restart-result.json"))?.filter(|o| o.id == id))
}

impl Agent {
    pub(super) async fn restart(
        &self,
        id: Uuid,
        run: Uuid,
        service: String,
        stamp: super::dashboard::Stamp,
    ) -> Result<Value> {
        let root = catalog::runtime(&self.account, id);
        let _exclusive = Lock::acquire(&root.join("restart.lock"))?;
        let (request, routed) = {
            let _operation = Lock::acquire(&root.join("operation.lock"))?;
            let item = Catalog::open(&self.account, false)?.get(id)?;
            ensure!(item.lease == Some(run), "run_changed");
            let report = Report::load(&root, run)?.context("missing owner")?;
            ensure!(
                report.publishable(&root) && report.replacing.is_none(),
                "owner_unavailable"
            );
            stamp.begin(self, &item).await?;
            let path = root.join("restart.json");
            if let Some(prev) = catalog::optional::<Request>(&path)?
                && prev.owner == report.owner
                && prev.run == run
            {
                ensure!(outcome(&root, prev.id)?.is_some(), "restart_in_progress");
            }
            let routed = Launch::read(&self.account, &item)?
                .context("missing launch")?
                .allocation
                .endpoints
                .contains_key(&service);
            let request = Request {
                id: Uuid::new_v4(),
                owner: report.owner,
                run,
                service,
                issued: ipc::stamp()?,
            };
            private::write_json(&path, &request)?;
            (request, routed)
        };
        let began = Instant::now();
        loop {
            if let Some(reply) = outcome(&root, request.id)? {
                let pid = reply.result.map_err(anyhow::Error::msg)?;
                // The old handle has already drained. Wait for the new
                // process's listener proof and an edge publication reply.
                if !routed
                    || self
                        .routes
                        .read()
                        .expect("routes")
                        .published(run, &request.service, pid)
                {
                    return Ok(
                        json!({"run":run,"service":request.service,"restarted":true,"pid":pid}),
                    );
                }
            }
            ensure!(
                request.owner.alive() && !owner::stopping(&root, run)?,
                "restart_interrupted: inspect the workspace state"
            );
            ensure!(
                began.elapsed() < Duration::from_secs(125),
                "restart_pending: inspect the workspace state"
            );
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }
}

pub(super) struct Replacement {
    id: Uuid,
    service: String,
    op: Restart,
    deadline: Instant,
}

impl Replacement {
    fn begin(
        root: &Path,
        launch: &Launch,
        report: &Report,
        graph: &Supervisor,
        limit: Duration,
    ) -> Result<Option<Self>> {
        let Some(req) = catalog::optional::<Request>(&root.join("restart.json"))? else {
            return Ok(None);
        };
        if req.owner != report.owner || req.run != report.run || outcome(root, req.id)?.is_some() {
            return Ok(None);
        }
        let start = || -> Result<Restart> {
            ensure!(ipc::fresh(req.issued), "stale_restart_request");
            ensure!(
                matches!(report.phase, Phase::Ready | Phase::Degraded),
                "not_ready"
            );
            owner::approved_commands(root, launch)?;
            graph.prepare_restart(&req.service)
        };
        match start() {
            Ok(op) => Ok(Some(Self {
                id: req.id,
                service: req.service,
                op,
                deadline: Instant::now()
                    + limit.min(Duration::from_secs(116))
                    + Duration::from_secs(5),
            })),
            Err(error) => {
                Self::finish(root, req.id, Err(error))?;
                Ok(None)
            }
        }
    }

    fn finish(root: &Path, id: Uuid, result: Result<u32>) -> Result<()> {
        private::write_json(
            &root.join("restart-result.json"),
            &Outcome {
                id,
                result: result.map_err(|e| format!("{e:#}")),
            },
        )
    }

    pub(super) fn tick(
        current: &mut Option<Self>,
        root: &Path,
        launch: &Launch,
        report: &mut Report,
        graph: &mut Supervisor,
        limit: Duration,
        authorize: impl Fn(Uuid) -> Result<()>,
    ) -> Result<bool> {
        if current.is_none() {
            *current = Self::begin(root, launch, report, graph, limit)?;
        }
        let Some(active) = current else {
            return Ok(false);
        };
        // Register every command, including a dependency check, while the
        // guardian is still waiting for permission to release it.
        let register = |report: &mut Report, state: &Supervisor| {
            report.save(root, Some(state))?;
            owner::approved_commands(root, launch)?;
            authorize(report.run)
        };
        let mut advance = || -> Result<Option<u32>> {
            if Instant::now() >= active.deadline {
                bail!("replacement failed to become healthy before its deadline");
            }
            if report.replacing.is_none() {
                if !graph.preflight_restart(&mut active.op, |state| register(report, state))? {
                    return Ok(None);
                }
                report.replacing = Some(active.service.clone());
                if launch.allocation.endpoints.contains_key(&active.service) {
                    report.withdrawal = Some(active.id);
                }
                report.phase = Phase::Degraded;
                report.save(root, Some(graph))?;
            }
            if let Some(id) = report.withdrawal {
                if catalog::optional::<Uuid>(&root.join("withdrawn.json"))? != Some(id) {
                    return Ok(None);
                }
                report.withdrawal = None;
            }
            graph.advance_registered(&mut active.op, |state| register(report, state))
        };
        let outcome = match advance() {
            Ok(None) => return Ok(true),
            Ok(Some(pid)) => Ok(pid),
            Err(error) => {
                graph.cancel_restart_probe(&mut active.op)?;
                Err(error)
            }
        };
        report.replacing = None;
        report.withdrawal = None;
        report.save(root, Some(graph))?;
        Self::finish(root, active.id, outcome)?;
        *current = None;
        Ok(true)
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;
