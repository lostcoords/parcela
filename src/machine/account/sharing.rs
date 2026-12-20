//! Only the authenticated account CLI or a confirmed dashboard operation
//! can ask the edge to share. A launch merely reserves possible origins.
use super::{
    Agent, Catalog, Item, Launch, Phase, Report, Target, catalog, dashboard::Stamp, owner,
};
use crate::{
    machine::edge::{
        protocol::{Action, Applied, Audience, Decision, Sharing},
        store::{self, Name},
    },
    state::private::Lock,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) struct Plan {
    pub url: String,
    pub handle: Uuid,
    pub revision: u64,
    name: Name,
}

impl Agent {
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
                name.lan()?.url(self.port)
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
        expected: Option<Uuid>,
        permit: Option<(Stamp, Uuid)>,
    ) -> Result<Value> {
        let id = target
            .get(&Catalog::open(&self.account, false)?)?
            .checkout
            .id;
        let root = catalog::runtime(&self.account, id);
        let _op = Lock::acquire(&root.join("operation.lock"))?;
        let _order = self.publications.lock().await;
        let item = Catalog::open(&self.account, false)?.get(id)?;
        ensure!(expected.is_none() || item.lease == expected, "run_changed");
        if let Some(run) = item.lease {
            let share = permit.as_ref().map(|(_, id)| *id);
            self.fence(&item, permit.map(|p| p.0)).await?;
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
