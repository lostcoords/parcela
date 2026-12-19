//! Only the authenticated account CLI or a confirmed dashboard operation
//! can ask the edge to share. A launch merely reserves possible origins.
use super::{
    Agent, Catalog, Item, Launch, Phase, Report, Target, catalog, dashboard::Stamp, owner,
};
use crate::{
    machine::edge::{
        protocol::{Action, Applied, Decision, Sharing},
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
    pub digest: String,
    name: Name,
}

impl Agent {
    pub(super) fn lan_allowed(&self) -> Result<bool> {
        let (machine, _) = self.enrolled()?;
        Ok(machine.lan.is_some() && machine.account(self.account.uid)?.allow_lan)
    }

    pub(super) fn lan_plan(&self, item: &Item, run: Uuid, service: &str) -> Result<Plan> {
        let (machine, _) = self.enrolled()?;
        ensure!(
            machine.lan.is_some() && machine.account(self.account.uid)?.allow_lan,
            "lan_not_permitted"
        );
        ensure!(item.lease == Some(run), "run_changed");
        let launch = Launch::read(&self.account, item)?.context("missing recorded run")?;
        ensure!(launch.allocation.run == run, "run_changed");
        let digest = crate::machine::policy::digest(launch.document.as_bytes());
        item.checkout.confirmed(Some(&digest))?;
        ensure!(
            launch.lan_candidate,
            "restart_required: review the new LAN origin and restart locally before sharing"
        );
        let name = launch
            .allocation
            .endpoints
            .get(service)
            .context("unknown HTTP service")?
            .0
            .clone();
        let root = catalog::runtime(&self.account, item.checkout.id);
        super::inputs::Inputs::load(&root)?.check(&launch.inputs)?;
        let report = Report::load(&root, run)?.context("service_not_ready")?;
        ensure!(
            !owner::stopping(&root, run)?
                && report.phase == Phase::Ready
                && report.publishable(&root),
            "service_not_ready"
        );
        let handle = self.routes.read().expect("routes").handle(run, service)?;
        Ok(Plan {
            digest,
            url: name.lan()?.url(self.port),
            handle,
            name,
            revision: machine.revision,
        })
    }

    fn fence(&self, item: &Item, approval: Option<Stamp>) -> Result<()> {
        if let Some(stamp) = approval {
            stamp.begin(&self.account, item)
        } else {
            Catalog::open(&self.account, true)?.advance(item.checkout.id, item.revision)
        }
    }

    pub(super) async fn share(
        &self,
        target: &Target,
        run: Uuid,
        service: &str,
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
        let plan = self.lan_plan(&item, run, service)?;
        if let Some((_, handle, revision)) = &approval {
            ensure!(
                (*handle, *revision) == (plan.handle, plan.revision),
                "share_changed"
            );
        }
        let (machine, _) = self.enrolled()?;
        ensure!(machine.revision == plan.revision, "policy_changed");
        self.fence(&item, approval.map(|a| a.0))?;
        store::endorse_lan(
            machine.account(self.account.uid)?,
            self.issuer_uid,
            &plan.name,
        )?;
        let action = Sharing::Lan {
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
                && shared.audience == "lan",
            "invalid_edge_reply"
        );
        {
            let mut routes = self.routes.write().expect("routes");
            routes
                .shares
                .retain(|s| s.run != run || s.service != service);
            routes.shares.push(shared);
        }
        self.view(&Catalog::open(&self.account, false)?.get(id)?)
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
            self.fence(&item, permit.map(|p| p.0))?;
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
        self.view(&Catalog::open(&self.account, false)?.get(id)?)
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
            let service = self
                .routes
                .read()
                .expect("routes")
                .shares
                .iter()
                .find(|s| s.id == id && s.run == run)
                .map(|s| s.service.clone())
                .context("share_changed")?;
            self.lan_plan(&item, run, &service)?;
        }
        self.fence(&item, Some(stamp))?;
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
