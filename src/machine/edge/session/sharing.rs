use super::Agent;
use crate::{
    ingress::Publication,
    machine::{
        edge::{
            directory::{Invitation, Share},
            protocol::{Applied, Audience, Shared, Sharing},
        },
        policy::Machine,
    },
};
use anyhow::{Context, Result, ensure};
use std::sync::atomic::Ordering;
use tokio::time::{Duration, Instant, sleep};
use uuid::Uuid;

const MAX_SHARES: usize = 64;

impl Agent {
    fn withdrawn(&self, run: Uuid, id: Option<Uuid>) -> Result<()> {
        let owner = self.account.id;
        self.edge.directory.drains.require_idle(owner, run, id)?;
        self.edge.directory.lan_drained(owner, run, id)?;
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        self.edge.device.drained(owner, run, id)?;
        Ok(())
    }

    // Only a deliberate End or Close waits for a quick confirmation.
    // Stay well inside one observation window. Slow workers continue to
    // own their registration and a retry observes the same grant ID.
    pub(super) async fn confirm_withdrawal(&self, run: Uuid, id: Option<Uuid>) -> Result<()> {
        let start = Instant::now();
        loop {
            let Err(problem) = self.withdrawn(run, id) else {
                return Ok(());
            };
            if start.elapsed() >= Duration::from_millis(450)
                || problem.to_string() == "tailnet_withdrawal_failed"
            {
                return Err(problem);
            }
            sleep(Duration::from_millis(10)).await;
        }
    }

    pub(super) fn shares(&mut self) -> Vec<Shared> {
        let mut current: Vec<_> = self
            .live
            .values_mut()
            .filter_map(|p| p.share.as_mut().map(|s| s.observe(true)))
            .collect();
        for share in &mut current {
            if matches!(
                share.state.as_str(),
                "drain_pending"
                    | "tailnet_withdrawal_failed"
                    | "tailnet_withdrawal_pending"
                    | "mdns_withdrawal_pending"
            ) {
                share.state = self
                    .withdrawn(share.run, Some(share.id))
                    .map_or_else(|problem| super::public_error(&problem), |_| "ended".into());
            }
        }
        current
    }

    fn shared(&mut self, run: Uuid, id: Uuid) -> Result<&mut Share> {
        ensure!(!run.is_nil() && !id.is_nil(), "share_unavailable");
        self.live
            .values_mut()
            .filter(|p| p.run == run)
            .filter_map(|p| p.share.as_deref_mut())
            .find(|s| s.status.id == id)
            .context("share_unavailable")
    }

    pub(super) async fn sharing(&mut self, machine: &Machine, action: Sharing) -> Result<Applied> {
        match action {
            Sharing::Begin {
                audience,
                run,
                binding,
                handle,
                policy,
            } => {
                ensure!(policy == machine.revision, "policy_changed");
                let account = machine.account(self.account.uid)?;
                match audience {
                    Audience::Lan => ensure!(
                        account.allow_lan && machine.lan.is_some(),
                        "lan_not_permitted"
                    ),
                    #[cfg(not(all(target_os = "linux", feature = "native-tailnet")))]
                    Audience::Tailnet => anyhow::bail!("tailnet_not_permitted"),
                    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
                    Audience::Tailnet => ensure!(
                        machine
                            .tailnet
                            .as_ref()
                            .is_some_and(|t| t.apps.contains(&account.id)),
                        "tailnet_not_permitted"
                    ),
                }
                ensure!(!run.is_nil(), "run_not_reserved");
                let allocation = self.runs.get(&run).context("run_not_reserved")?;
                let (service, (name, _)) = allocation
                    .endpoints
                    .iter()
                    .find(|(_, (name, _))| name.binding == binding)
                    .context("service_not_reserved")?;
                let count = self.live.values().filter(|p| p.share.is_some()).count();
                let current = self
                    .live
                    .get_mut(&binding)
                    .filter(|p| p.run == run && p.handle == handle && p.lease.witness().live())
                    .context("binding_changed")?;
                // Idempotent requests never extend a deadline. A new explicit
                // request can replace a failed or expired advertisement.
                if let Some(share) = &mut current.share {
                    share.status.check_audience(audience)?;
                    let status = share.observe(false);
                    if share.live() {
                        return Ok(Applied::Shared(status));
                    }
                    self.edge.directory.drains.require_idle(
                        account.id,
                        run,
                        Some(share.status.id),
                    )?;
                    // Preserve the old notice and its retry ID until the
                    // replacement actually obtains the external reservation.
                } else {
                    ensure!(count < MAX_SHARES, "share_quota_exceeded");
                }
                let invite = Invitation {
                    run,
                    service: service.clone(),
                    name: name.clone(),
                    publication: Publication {
                        run: u64::try_from(allocation.generation)?,
                        revision: self.edge.revision.fetch_add(1, Ordering::Relaxed),
                    },
                    local: current.lease.witness(),
                    backend: current.backend.clone(),
                };
                let mut share = match audience {
                    Audience::Lan => {
                        // A previous tailnet worker may still be withdrawing,
                        // even if the original account session has ended.
                        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
                        self.edge.device.require_idle(binding)?;
                        self.edge
                            .directory
                            .invite(&self.edge.policy, machine, account.id, invite)
                            .await?
                    }
                    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
                    Audience::Tailnet => self.edge.directory.invite_tailnet(
                        &self.edge.device,
                        &self.edge.store,
                        machine,
                        account.id,
                        invite,
                    )?,
                    #[cfg(not(all(target_os = "linux", feature = "native-tailnet")))]
                    Audience::Tailnet => anyhow::bail!("tailnet_not_permitted"),
                };
                ensure!(
                    self.edge.policy.borrow().revision == machine.revision,
                    "policy_changed"
                );
                let status = share.observe(false);
                current.share = Some(Box::new(share));
                Ok(Applied::Shared(status))
            }
            Sharing::End { run, id } => {
                ensure!(!run.is_nil(), "run_not_reserved");
                let mut matched = false;
                for publication in self.live.values_mut().filter(|p| p.run == run) {
                    if let Some(share) = &mut publication.share
                        && id.is_none_or(|id| id == share.status.id)
                    {
                        share.end();
                        matched = true;
                    }
                }
                ensure!(id.is_none() || matched, "share_unavailable");
                let result = self.confirm_withdrawal(run, id).await;
                for publication in self.live.values_mut().filter(|p| p.run == run) {
                    if let Some(share) = &mut publication.share
                        && id.is_none_or(|id| id == share.status.id)
                    {
                        if let Err(problem) = &result {
                            share.status.state = super::public_error(problem);
                        } else {
                            publication.share = None;
                        }
                    }
                }
                result?;
                Ok(Applied::Done)
            }
            Sharing::Visitors { run, id } => {
                let share = self.shared(run, id)?;
                Ok(Applied::Visitors {
                    share: share.observe(false),
                    visitors: share.visitors()?,
                })
            }
            Sharing::Decide {
                run,
                id,
                visitor,
                decision,
            } => {
                self.shared(run, id)?.decide(visitor, decision).await?;
                Ok(Applied::Done)
            }
        }
    }
}
