//! Only the authenticated account CLI or a confirmed dashboard operation
//! can ask the edge to share. A launch merely reserves possible origins.
//! The owner can leave standing consent in the dashboard, which shares each
//! service once per run through the same checks.
use super::{
    Agent, Catalog, Item, Launch, Phase, Report, Target, catalog,
    dashboard::{Preferences, Stamp},
    owner,
};
use crate::{
    machine::edge::{
        protocol::{Action, Applied, Audience, Decision, Sharing},
        store::{self, Name},
    },
    state::private::{self, Lock},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use uuid::Uuid;

pub(super) struct Plan {
    pub url: String,
    pub handle: Uuid,
    pub revision: u64,
    name: Name,
}

pub(super) enum Withdrawal {
    Run(Option<Uuid>),
    Grant { run: Uuid, id: Uuid },
}

/// The services of one run that standing consent has already covered.
/// Saved before the request, so neither an ended share nor a lost reply
/// is ever shared again by itself.
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Covered {
    run: Uuid,
    services: BTreeSet<String>,
}

impl Covered {
    fn of(saved: Option<Self>, run: Uuid) -> Self {
        saved.filter(|c| c.run == run).unwrap_or(Self {
            run,
            services: BTreeSet::new(),
        })
    }
}

impl Agent {
    pub(super) fn tailnet_permitted(&self) -> Result<bool> {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        return Ok(self
            .enrolled()?
            .0
            .tailnet
            .is_some_and(|t| t.apps.contains(&self.account.id)));
        #[cfg(not(all(target_os = "linux", feature = "native-tailnet")))]
        Ok(false)
    }

    /// Runs beside the heartbeat, which never waits for a publication.
    pub(super) fn share_on_start(self: &Arc<Self>) {
        let Ok(only) = self.standing.clone().try_lock_owned() else {
            return;
        };
        let agent = self.clone();
        tokio::spawn(async move {
            let _only = only;
            if let Err(error) = agent.cover_runs().await {
                agent.routes.write().expect("routes").error = Some(error.to_string());
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        });
    }

    async fn cover_runs(&self) -> Result<()> {
        if !Preferences::load(&self.account)?.share_on_start || !self.tailnet_permitted()? {
            return Ok(());
        }
        for item in Catalog::open(&self.account, false)?.all(true)? {
            let id = item.checkout.id;
            let Some(run) = item.lease else { continue };
            let services = self.routes.read().expect("routes").published_services(run);
            let path = catalog::runtime(&self.account, id).join("shared-on-start.json");
            let mut covered = Covered::of(catalog::optional(&path)?, run);
            for service in services {
                if covered.services.contains(&service) {
                    continue;
                }
                let shared = self
                    .routes
                    .read()
                    .expect("routes")
                    .shares
                    .iter()
                    .any(|s| s.run == run && s.service == service);
                // A missing approval or an origin from an older launch has
                // no effect yet. The dashboard explains it. Look again later.
                let item = Catalog::open(&self.account, false)?.get(id)?;
                if !shared
                    && self
                        .share_plan(&item, run, &service, Audience::Tailnet)
                        .is_err()
                {
                    continue;
                }
                covered.services.insert(service.clone());
                private::write_json(&path, &covered)?;
                if !shared {
                    self.share(&Target::Id(id), run, &service, Audience::Tailnet, None)
                        .await?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn share_plan(
        &self,
        item: &Item,
        run: Uuid,
        service: &str,
        audience: Audience,
    ) -> Result<Plan> {
        let (machine, _) = self.enrolled()?;
        let owner = machine.account(self.account.uid)?;
        ensure!(item.lease == Some(run), "run_changed");
        let launch = Launch::read(&self.account, item)?.context("missing recorded run")?;
        ensure!(launch.allocation.run == run, "run_changed");
        let digest = crate::machine::policy::digest(launch.document.as_bytes());
        item.checkout.confirmed(Some(&digest))?;
        let name = launch
            .allocation
            .endpoints
            .get(service)
            .context("unknown HTTP service")?
            .0
            .clone();
        if let Some(current) = self
            .routes
            .read()
            .expect("routes")
            .shares
            .iter()
            .find(|s| s.run == run && s.service == service)
        {
            current.check_audience(audience).context(
                "unshare_required: end sharing for this service before changing its audience",
            )?;
        }
        let url = match audience {
            Audience::Lan => {
                ensure!(
                    machine.lan.is_some() && owner.allow_lan,
                    "lan_not_permitted"
                );
                ensure!(
                    launch.lan_candidate,
                    "restart_required: review the new LAN origin and restart locally before sharing"
                );
                name.lan()?.url(self.lan_port)
            }
            #[cfg(not(all(target_os = "linux", feature = "native-tailnet")))]
            Audience::Tailnet => anyhow::bail!("tailnet_unavailable"),
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            Audience::Tailnet => {
                let policy = machine.tailnet.as_ref().context("tailnet_not_permitted")?;
                let candidate = name.tailnet(owner.id, policy)?;
                let url = candidate.url(443);
                ensure!(
                    launch.tailnet_candidates.get(service) == Some(&url),
                    "restart_required: review the new private origin and restart locally before sharing"
                );
                if policy.names == crate::machine::policy::Naming::Services {
                    ensure!(
                        policy
                            .services
                            .get(&candidate.hostname)
                            .is_some_and(|s| s.owner == owner.id),
                        "service_approval_required: ask the administrator to reserve {} on TCP 443 with {} as its sole host. The local app is unchanged.",
                        candidate.hostname,
                        policy.device.node
                    );
                }
                url
            }
        };
        let root = catalog::runtime(&self.account, item.checkout.id);
        super::inputs::Inputs::resolve(&root, &item.checkout.source, None)?
            .check(&launch.inputs)?;
        let report = Report::load(&root, run)?.context("service_not_ready")?;
        ensure!(
            !owner::stopping(&root, run)?
                && report.phase == Phase::Ready
                && report.publishable(&root),
            "service_not_ready"
        );
        let handle = self.routes.read().expect("routes").handle(run, service)?;
        Ok(Plan {
            url,
            handle,
            name,
            revision: machine.revision,
        })
    }

    async fn fence(&self, item: &Item, approval: Option<Stamp>) -> Result<()> {
        if let Some(stamp) = approval {
            stamp.begin(self, item).await
        } else {
            Catalog::open(&self.account, true)?.advance(item.checkout.id, item.revision)
        }
    }

    pub(super) async fn share(
        &self,
        target: &Target,
        run: Uuid,
        service: &str,
        audience: Audience,
        approval: Option<(Stamp, Uuid, u64)>,
    ) -> Result<Value> {
        let id = target
            .get(&Catalog::open(&self.account, false)?)?
            .checkout
            .id;
        let root = catalog::runtime(&self.account, id);
        let _op = Lock::acquire(&root.join("operation.lock"))?;
        let _order = self.publications.lock().await;
        let item = Catalog::open(&self.account, false)?.get(id)?;
        let plan = self.share_plan(&item, run, service, audience)?;
        if let Some((_, handle, revision)) = &approval {
            ensure!(
                (*handle, *revision) == (plan.handle, plan.revision),
                "share_changed"
            );
        }
        let (machine, _) = self.enrolled()?;
        ensure!(machine.revision == plan.revision, "policy_changed");
        self.fence(&item, approval.map(|a| a.0)).await?;
        if audience == Audience::Lan {
            store::endorse_lan(
                machine.account(self.account.uid)?,
                self.issuer_uid,
                &plan.name,
            )?;
        }
        let action = Sharing::Begin {
            audience,
            run,
            binding: plan.name.binding,
            handle: plan.handle,
            policy: plan.revision,
        };
        let Applied::Shared(shared) = self.link.request(Action::Sharing(action)).await? else {
            anyhow::bail!("invalid_edge_reply");
        };
        ensure!(
            shared.run == run
                && shared.service == service
                && shared.url == plan.url
                && shared.audience == audience,
            "invalid_edge_reply"
        );
        {
            let mut routes = self.routes.write().expect("routes");
            routes
                .shares
                .retain(|s| s.run != run || s.service != service);
            routes.shares.push(shared);
        }
        drop(_order);
        let current = Catalog::open(&self.account, false)?.get(id)?;
        self.view(&current).await
    }

    pub(super) async fn unshare(
        &self,
        target: &Target,
        withdrawal: Withdrawal,
        approval: Option<Stamp>,
    ) -> Result<Value> {
        let id = target
            .get(&Catalog::open(&self.account, false)?)?
            .checkout
            .id;
        let root = catalog::runtime(&self.account, id);
        let _op = Lock::acquire(&root.join("operation.lock"))?;
        let _order = self.publications.lock().await;
        let item = Catalog::open(&self.account, false)?.get(id)?;
        let (expected, share) = match withdrawal {
            Withdrawal::Run(expected) => (expected, None),
            Withdrawal::Grant { run, id } => (Some(run), Some(id)),
        };
        ensure!(expected.is_none() || item.lease == expected, "run_changed");
        if let Some(run) = item.lease {
            self.fence(&item, approval).await?;
            let result = self
                .link
                .request(Action::Sharing(Sharing::End { run, id: share }))
                .await?;
            ensure!(matches!(result, Applied::Done), "invalid_edge_reply");
            self.routes
                .write()
                .expect("routes")
                .shares
                .retain(|s| s.run != run || share.is_some_and(|id| id != s.id));
        }
        drop(_order);
        let current = Catalog::open(&self.account, false)?.get(id)?;
        self.view(&current).await
    }

    pub(super) async fn visitors(&self, item: &Item, id: Uuid) -> Result<Value> {
        let run = item.lease.context("run_changed")?;
        let reply = self
            .link
            .request(Action::Sharing(Sharing::Visitors { run, id }))
            .await?;
        let Applied::Visitors { share, visitors } = reply else {
            anyhow::bail!("invalid_edge_reply")
        };
        ensure!(share.id == id && share.run == run, "share_changed");
        Ok(json!({"workspace":item.checkout.id,"share":share,"visitors":visitors}))
    }

    pub(super) async fn decide(
        &self,
        workspace: Uuid,
        run: Uuid,
        id: Uuid,
        visitor: Uuid,
        decision: Decision,
        stamp: Stamp,
    ) -> Result<Value> {
        let root = catalog::runtime(&self.account, workspace);
        let _op = Lock::acquire(&root.join("operation.lock"))?;
        let item = Catalog::open(&self.account, false)?.get(workspace)?;
        ensure!(item.lease == Some(run), "run_changed");
        if decision == Decision::Approve {
            let (service, audience) = self
                .routes
                .read()
                .expect("routes")
                .shares
                .iter()
                .find(|s| s.id == id && s.run == run)
                .map(|s| (s.service.clone(), s.audience))
                .context("share_changed")?;
            self.share_plan(&item, run, &service, audience)?;
        }
        self.fence(&item, Some(stamp)).await?;
        let reply = self
            .link
            .request(Action::Sharing(Sharing::Decide {
                run,
                id,
                visitor,
                decision,
            }))
            .await?;
        ensure!(matches!(reply, Applied::Done), "invalid_edge_reply");
        Ok(json!({"ok":true}))
    }
}

#[test]
fn standing_consent_covers_each_service_once_per_run() {
    let run = Uuid::new_v4();
    let covered = || Covered {
        run,
        services: ["web".to_owned()].into(),
    };
    // An ended share stays ended until the next run.
    assert!(Covered::of(Some(covered()), run).services.contains("web"));
    assert!(
        Covered::of(Some(covered()), Uuid::new_v4())
            .services
            .is_empty()
    );
    assert!(Covered::of(None, run).services.is_empty());
}

#[test]
fn older_agents_cannot_decode_exact_withdrawal_as_run_wide() -> Result<()> {
    use super::Command;
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    enum PreviousCommand {
        Unshare(Target, Option<Uuid>),
    }

    let workspace = Uuid::new_v4();
    let run = Uuid::new_v4();
    for expected in [None, Some(run)] {
        let wire = serde_json::to_value(Command::Unshare(Target::Id(workspace), expected))?;
        let PreviousCommand::Unshare(target, received) = serde_json::from_value(wire)?;
        assert!(matches!(target, Target::Id(id) if id == workspace));
        assert_eq!(received, expected);
    }
    let grant = Uuid::new_v4();
    let wire = serde_json::to_value(Command::UnshareGrant {
        target: Target::Id(workspace),
        run,
        grant,
    })?;
    assert!(serde_json::from_value::<PreviousCommand>(wire.clone()).is_err());
    assert!(matches!(
        serde_json::from_value::<Command>(wire)?,
        Command::UnshareGrant { target: Target::Id(id), run: r, grant: g }
            if (id, r, g) == (workspace, run, grant)
    ));
    Ok(())
}
