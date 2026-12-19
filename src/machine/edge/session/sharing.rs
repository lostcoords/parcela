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
use tokio::task::JoinSet;
use uuid::Uuid;

const MAX_SHARES: usize = 8;

impl Agent {
    pub(super) fn shares(&mut self) -> Vec<Shared> {
        self.live
            .values_mut()
            .filter_map(|p| p.share.as_mut().map(|s| s.observe(true)))
            .collect()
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
                    current.share = None;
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
                let mut drains = JoinSet::new();
                for publication in self.live.values_mut().filter(|p| p.run == run) {
                    if publication
                        .share
                        .as_ref()
                        .is_some_and(|s| id.is_none_or(|id| id == s.status.id))
                        && let Some(share) = publication.share.take()
                    {
                        drains.spawn(share.withdraw());
                    }
                }
                let matched = !drains.is_empty();
                let mut result = Ok(());
                while let Some(outcome) = drains.join_next().await {
                    if let Err(e) = outcome.context("drain_pending").and_then(|v| v) {
                        result = Err(e);
                    }
                }
                result?;
                self.edge.directory.lan_drained(self.account.id, run, id)?;
                #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
                self.edge.device.drained(self.account.id, run, id)?;
                ensure!(id.is_none() || matched, "share_unavailable");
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
