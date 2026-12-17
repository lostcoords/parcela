//! A pending RPC stays with this owner until the requested process has passed
//! its own probes. The regular watch loop keeps serving status and stop requests.
use super::{Owner, Phase, control, private, router};
use crate::{
    environment::{lifecycle::current_session, supervisor::restart::Restart},
    state::registry::SessionStatus,
};
use anyhow::{Result, ensure};
use serde_json::json;
use std::time::{Duration, Instant};

pub(in crate::environment) struct Replacement {
    pending: control::Pending,
    restart: Restart,
    service: String,
    http: bool,
    deadline: Instant,
    _locks: [private::Lock; 2],
}

impl Owner<'_> {
    pub(super) fn eligible(&self, name: &str) -> bool {
        self.record.session.kind == "up"
            && self.ready.load(std::sync::atomic::Ordering::Relaxed)
            && matches!(self.record.phase, Phase::Running | Phase::Starting)
            && self.replacement.is_none()
            && self
                .record
                .manifest
                .processes
                .get(name)
                .is_some_and(|process| process.compose.is_none())
            && !self.record.manifest.processes.values().any(|p| {
                p.compose
                    .as_ref()
                    .is_some_and(|compose| compose.routes.contains_key(name))
            })
    }

    pub(super) fn queue_restart(
        &mut self,
        pending: control::Pending,
        service: String,
    ) -> Result<()> {
        let prepare = || {
            let current = current_session(self.registry, &self.record.session)?;
            ensure!(
                matches!(
                    current.status,
                    SessionStatus::Ready | SessionStatus::Starting
                ) && self.eligible(&service),
                "restart SERVICE requires an active service after initial readiness, with no restart in progress"
            );
            let locks = [
                private::Lock::acquire(&self.path.join("restart.lock"))?,
                private::Lock::acquire(&self.path.join("task.lock"))?,
            ];
            self.registry.check_source(self.workspace)?;
            let restart = self.supervisor.prepare_restart(&service)?;
            Ok((restart, locks))
        };
        let (restart, locks) = match prepare() {
            Ok(v) => v,
            Err(error) => {
                let _ = pending.reply(&self.record.session, Err(error));
                return Ok(());
            }
        };
        let http = self.record.manifest.services.contains_key(&service);
        if http {
            // All routes in this generation share one publication lease.
            self.enter(Phase::Starting)?;
            super::revoke(self.registry);
        }
        self.replacement = Some(Replacement {
            pending,
            restart,
            service,
            http,
            deadline: Instant::now() + Duration::from_secs(15),
            _locks: locks,
        });
        Ok(())
    }

    pub(super) fn advance_restart(&mut self, timeout: u64) -> Result<()> {
        let Some(op) = self.replacement.as_mut() else {
            return Ok(());
        };
        let spawned = op.restart.spawned;
        let result = if Instant::now() >= op.deadline {
            Err(anyhow::anyhow!(
                "{} restart timed out; inspect its logs",
                op.service
            ))
        } else {
            current_session(self.registry, &self.record.session)
                .and_then(|_| self.registry.check_source(self.workspace))
                .and_then(|_| self.supervisor.advance_restart(&mut op.restart))
        };
        if !spawned && op.restart.spawned {
            self.record.children = self.supervisor.children();
            self.record.save(self.path)?;
            op.deadline = Instant::now() + Duration::from_secs(timeout);
        }
        let result = match result {
            Ok(None) => return Ok(()),
            Ok(Some(pid)) => {
                if op.http {
                    if self.record.phase != Phase::Running {
                        return Ok(());
                    }
                    let Ok(router) = router::current(self.registry.state_path()) else {
                        return Ok(());
                    };
                    if !router::route_published(self.registry, &router, &self.record.session) {
                        return Ok(());
                    }
                }
                Ok(
                    json!({"environment_id":self.workspace.id,"generation":self.record.session.generation,
                    "service":op.service,"restarted":true,"pid":pid}),
                )
            }
            Err(error) => Err(error),
        };
        self.finish_restart(result);
        Ok(())
    }

    pub(super) fn finish_restart(&mut self, result: Result<serde_json::Value>) {
        if let Some(op) = self.replacement.take() {
            let _ = op.pending.reply(&self.record.session, result);
        }
    }

    pub(super) fn waiting_for_http_restart(&self) -> bool {
        self.replacement
            .as_ref()
            .is_some_and(|op| op.http && !op.restart.spawned)
    }
}
