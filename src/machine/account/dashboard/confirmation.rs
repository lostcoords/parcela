//! An approval names exactly one operation in one reviewed workspace state.
//! The browser receives a short-lived opaque ID. It cannot change an argument
//! at confirmation time. A later state transition fences every previous tab.
use super::{Agent, browser::Session, ipc, policy, worktree};
use crate::machine::{
    account::{
        catalog::{self, Catalog, Item, Launch},
        inputs::Inputs,
        operation::Evidence,
    },
    checkout::WorktreeRemoval,
    data::{self, Resolution, SnapshotOrigin},
    edge::protocol::{Audience, Decision},
    policy::Account,
};
use crate::project::config::Manifest;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

const MAX_AGE: u64 = 120_000;

#[derive(Deserialize)]
#[serde(
    deny_unknown_fields,
    tag = "action",
    content = "params",
    rename_all = "snake_case"
)]
pub(super) enum Intent {
    Worktree(worktree::Request),
    Share {
        audience: Audience,
        run: Uuid,
        service: String,
    },
    Unshare {
        run: Uuid,
        share: Uuid,
    },
    Visitor {
        run: Uuid,
        share: Uuid,
        visitor: Uuid,
        decision: Decision,
    },
    Up {
        digest: String,
    },
    Teardown {
        digest: String,
        review: String,
    },
    Down {
        run: Uuid,
    },
    Restart {
        run: Uuid,
        service: String,
    },
    Retire {
        digest: String,
    },
    DeleteWorktree {
        digest: String,
    },
    Snapshot {
        digest: String,
        name: String,
    },
    Restore {
        digest: String,
        name: String,
    },
    Fresh {
        digest: String,
        review: String,
    },
    Setup {
        digest: String,
        generation: i64,
        decision: Resolution,
    },
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum Effect {
    Change,
    Withdraw,
    Retire,
}

impl Intent {
    fn effect(&self) -> Effect {
        match self {
            Self::Unshare { .. }
            | Self::Visitor {
                decision: Decision::Deny | Decision::Revoke,
                ..
            } => Effect::Withdraw,
            Self::Retire { .. } | Self::DeleteWorktree { .. } => Effect::Retire,
            _ => Effect::Change,
        }
    }

    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Worktree(_) => "worktree",
            Self::Share { .. } => "share",
            Self::Unshare { .. } => "unshare",
            Self::Visitor { .. } => "visitor",
            Self::Up { .. } => "up",
            Self::Teardown { .. } => "teardown",
            Self::Down { .. } => "down",
            Self::Restart { .. } => "restart",
            Self::Retire { .. } => "retire",
            Self::DeleteWorktree { .. } => "delete_worktree",
            Self::Snapshot { .. } => "snapshot",
            Self::Restore { .. } => "restore",
            Self::Fresh { .. } => "fresh",
            Self::Setup { .. } => "setup",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    revision: i64,
    command: Intent,
}

pub(super) struct Pending {
    pub stamp: Stamp,
    pub command: Intent,
    pub origin: Option<SnapshotOrigin>,
    pub publication: Option<(Uuid, u64)>,
    pub worktree_proof: Option<String>,
    pub removal: Option<WorktreeRemoval>,
}

pub(in crate::machine::account) struct Stamp {
    pub(super) session: Session,
    issued: u64,
    enrollment: Uuid,
    item: Item,
    effect: Effect,
    pub(in crate::machine::account) inputs: Option<String>,
    pub(in crate::machine::account) teardown: Option<String>,
}

fn launch(account: &Account, item: &Item) -> Result<Launch> {
    let record = Launch::read(account, item)?.context("missing recorded run")?;
    ensure!(Some(record.allocation.run) == item.lease, "run_changed");
    Ok(record)
}

impl Stamp {
    pub(super) fn fresh(&self, now: u64) -> bool {
        now >= self.issued && now - self.issued < MAX_AGE
    }
    pub(super) fn workspace(&self) -> Uuid {
        self.item.checkout.id
    }

    /// Called under the workspace operation lock. Invalidating prior
    /// confirmations before executing also covers a partial/failed action.
    pub(in crate::machine::account) async fn begin(self, agent: &Agent, item: &Item) -> Result<()> {
        let account = &agent.account;
        ensure!(
            self.fresh(ipc::stamp()?) && self.enrollment == account.id && item == &self.item,
            "workspace_changed: review this operation again"
        );
        let mut catalog = Catalog::open(account, true)?;
        self.authorize(agent, &mut catalog).await
    }

    async fn authorize(self, agent: &Agent, catalog: &mut Catalog) -> Result<()> {
        // No network call while holding a SQLite write lock. Never reuse
        // the earlier peer or session check after backing off for a writer.
        for delay in [0, 20, 50, 100, 200, 350] {
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            self.session.recheck().await?;
            agent.browser.check(&self.session)?;
            if catalog.try_advance_checked(
                self.workspace(),
                self.item.revision,
                self.effect == Effect::Retire,
                || {
                    // Recheck the pinned allocation and owner after any wait for
                    // the browser or catalog. Failure rolls back the revision.
                    if self.effect != Effect::Withdraw && self.item.lease.is_some() {
                        Evidence::for_action(&agent.account, &self.item)?;
                    }
                    ensure!(
                        self.fresh(agent.browser.check(&self.session)?),
                        "confirmation expired"
                    );
                    Ok(())
                },
            )? {
                return Ok(());
            }
        }
        anyhow::bail!("workspace_busy")
    }
}

impl Agent {
    pub(super) async fn prepare(&self, id: Uuid, session: Session, bytes: &[u8]) -> Result<Value> {
        let Prepare { revision, command } = serde_json::from_slice(bytes)?;
        let item = Catalog::open(&self.account, false)?.get(id)?;
        ensure!(
            item.revision == revision,
            "workspace_changed: refresh and review again"
        );
        let effect = command.effect();
        if effect != Effect::Retire && !matches!(command, Intent::Down { .. }) {
            item.require_live_registration()?;
        }
        if effect != Effect::Withdraw {
            Evidence::for_action(&self.account, &item)?;
        }
        let mut origin = None;
        let mut commands = Vec::new();
        let mut teardown = None;
        let mut publication = None;
        let mut sharing = Value::Null;
        let mut worktree = None;
        let mut removal = None;
        match &command {
            Intent::Worktree(request) => {
                worktree = Some(
                    worktree::prepare(
                        self.account.clone(),
                        item.clone(),
                        &session,
                        request.clone(),
                    )
                    .await?,
                );
            }
            Intent::Share {
                run,
                service,
                audience,
            } => {
                let plan = self.share_plan(&item, *run, service, *audience)?;
                publication = Some((plan.handle, plan.revision));
                let duration =
                    (*audience == Audience::Lan).then(|| Audience::LAN_DURATION.as_secs());
                sharing = json!({"url":plan.url,"service":service,"duration":duration,"audience":audience});
            }
            Intent::Unshare { run, share } => {
                ensure!(item.lease == Some(*run), "run_changed");
                let routes = self.routes.read().expect("routes");
                let matched = routes
                    .shares
                    .iter()
                    .find(|s| s.run == *run && s.id == *share)
                    .context("share_changed")?;
                sharing = json!(matched);
            }
            Intent::Visitor {
                run,
                share,
                visitor,
                decision,
            } => {
                ensure!(item.lease == Some(*run), "run_changed");
                let list = self.visitors(&item, *share).await?;
                if *decision == Decision::Approve {
                    let service = list["share"]["service"].as_str().context("share_changed")?;
                    let audience = serde_json::from_value(list["share"]["audience"].clone())?;
                    self.share_plan(&item, *run, service, audience)?;
                }
                let request = list["visitors"]
                    .as_array()
                    .context("invalid_edge_reply")?
                    .iter()
                    .find(|v| v["id"] == json!(visitor))
                    .context("visitor_changed")?;
                ensure!(
                    matches!(
                        (decision, request["state"].as_str()),
                        (Decision::Approve | Decision::Deny, Some("requested"))
                            | (Decision::Revoke, Some("approved" | "active"))
                    ),
                    "visitor_changed"
                );
                sharing = json!({"share":list["share"],"visitor":request,"decision":decision});
            }
            Intent::Down { run } | Intent::Restart { run, .. } => {
                ensure!(item.lease == Some(*run), "run_changed");
                let record = launch(&self.account, &item)?;
                let manifest = Manifest::parse(&record.document)?;
                if let Intent::Restart { service, .. } = &command {
                    item.checkout
                        .confirmed(Some(&policy::digest(record.document.as_bytes())))?;
                    ensure!(
                        manifest.compose().is_none(),
                        "compose_cli_required: restart this workspace from the owner terminal"
                    );
                    let process = manifest.processes.get(service).context("unknown service")?;
                    commands.push(json!({"name":service,"command":process.command}));
                } else if record.teardown.is_none() {
                    for (name, p) in manifest.processes {
                        if p.compose.is_some() {
                            commands.push(json!({"name":name,"command":"Stop recorded containers by ID. Retain volumes."}));
                        } else if let Some(stop) = p.stop {
                            commands.push(json!({"name":name,"command":stop}));
                        }
                    }
                }
            }
            Intent::Teardown { digest, review } => {
                ensure!(
                    matches!(session, Session::Local(_)),
                    "local_confirmation_required"
                );
                ensure!(item.lease.is_none(), "stop the workspace first");
                let (_, manifest) = item.checkout.confirmed(Some(digest))?;
                let _lock = data::authorize_teardown(
                    &self.account,
                    &item.checkout.resource(),
                    &manifest,
                    review,
                )?;
                let hook = manifest.hooks.teardown.context("no teardown hook")?;
                commands.push(json!({"name":"hooks.teardown","command":hook.command}));
                teardown = Some(review.clone());
            }
            Intent::Retire { digest } | Intent::DeleteWorktree { digest } => {
                self.reviewed_retirement(&item, digest).await?;
                if matches!(command, Intent::DeleteWorktree { .. }) {
                    session.recheck().await?;
                    self.browser.check(&session)?;
                    removal = Some(self.review_deletion(item.clone()).await?);
                }
            }
            Intent::Up { digest }
            | Intent::Snapshot { digest, .. }
            | Intent::Restore { digest, .. }
            | Intent::Fresh { digest, .. }
            | Intent::Setup { digest, .. } => {
                ensure!(item.lease.is_none(), "stop the workspace first");
                let (_, manifest) = item.checkout.confirmed(Some(digest))?;
                ensure!(
                    !matches!(command, Intent::Up { .. }) || manifest.compose().is_none(),
                    "compose_cli_required: review the Compose file and run parcela up in your terminal"
                );
                if let Intent::Restore { name, .. } = &command {
                    origin = Some(data::review_source(
                        &self.account,
                        &item.checkout.resource(),
                        &manifest,
                        name,
                    )?);
                }
            }
        }
        let source = json!(origin);
        let mut inputs = None;
        let mut environment = Value::Null;
        if matches!(
            &command,
            Intent::Up { .. } | Intent::Restart { .. } | Intent::Teardown { .. }
        ) {
            let approved = Inputs::resolve(
                &catalog::runtime(&self.account, id),
                &item.checkout.source,
                None,
            )?;
            if matches!(&command, Intent::Restart { .. }) {
                approved.check(&launch(&self.account, &item)?.inputs)?;
            }
            environment = approved.review();
            inputs = approved.fingerprint;
        }
        session.recheck().await?;
        let stamp = Stamp {
            session,
            issued: ipc::stamp()?,
            enrollment: self.account.id,
            item,
            effect,
            inputs,
            teardown,
        };
        let folder = removal.as_ref().map(|plan| {
            json!({
                "root": plan.root, "commit":plan.commit, "branch":plan.branch, "jj_workspace": plan.jj_workspace
            })
        });
        let approval = self.browser.offer(Pending {
            stamp,
            command,
            origin,
            publication,
            worktree_proof: worktree.as_ref().map(|p| p.proof.clone()),
            removal,
        })?;
        Ok(
            json!({"approval":approval,"expires_in":MAX_AGE/1000,"commands":commands,"source":source,"environment":environment,"sharing":sharing,"worktree":worktree.map(|p|p.view),"removal":folder}),
        )
    }
}

#[cfg(test)]
mod tests;
