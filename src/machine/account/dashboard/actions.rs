//! Fixed, owner-only operations on an existing registration. A browser
//! cannot supply a path, shell command, environment, port or target URL.
use super::{
    Agent,
    browser::Session,
    confirmation::{Intent, Pending},
    retirement, worktree,
};
use crate::{
    machine::{
        account::{
            Target, Withdrawal,
            catalog::{self, Catalog},
            operation,
        },
        checkout, data,
        edge::protocol::{Action, Applied},
        policy::Account,
    },
    state::private,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use tokio::task::spawn_blocking;
use uuid::Uuid;

mod plan;
mod service_logs;
#[cfg(test)]
mod tests;

/// How many project colors style.css defines.
const TONES: u8 = 8;

/// The owner's dashboard choices. A project can't supply any of them.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::machine::account) struct Preferences {
    /// Share each service on the tailnet once per run. Only the owner's own
    /// devices can open it without approval. An account without private
    /// access shares nothing.
    pub(in crate::machine::account) share_on_start: bool,
    colors: BTreeMap<String, u8>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            share_on_start: true,
            colors: BTreeMap::new(),
        }
    }
}

impl Preferences {
    fn path(account: &Account) -> PathBuf {
        account.state().join("dashboard.json")
    }

    pub(in crate::machine::account) fn load(account: &Account) -> Result<Self> {
        Ok(catalog::optional(&Self::path(account))?.unwrap_or_default())
    }

    fn save(&self, account: &Account) -> Result<()> {
        ensure!(
            self.colors.len() <= 256
                && self
                    .colors
                    .iter()
                    .all(|(project, tone)| project.len() <= 253 && *tone < TONES),
            "invalid_preferences"
        );
        private::write_json(&Self::path(account), self)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirm {
    approval: String,
}

fn workspace(path: &str) -> Result<(Uuid, &str)> {
    let Some((id, action)) = path
        .strip_prefix("/api/workspaces/")
        .and_then(|s| s.split_once('/'))
    else {
        bail!("unknown_action")
    };
    let uuid = Uuid::parse_str(id)?;
    ensure!(uuid.to_string() == id, "invalid_workspace");
    Ok((uuid, action))
}

impl Agent {
    fn state(&self, csrf: &str, health: Value, workspaces: Value) -> Result<Value> {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        let health = {
            let mut health = health;
            self.device_view(&mut health)?;
            health
        };
        // Enrich only the owner's dashboard. Do not persist timings or
        // include them in general status, CLI replies or shared grants.
        let mut workspaces = workspaces;
        if let Some(rows) = workspaces.as_array_mut() {
            for row in rows {
                let Some(run) = row["run"].as_str().and_then(|s| Uuid::parse_str(s).ok()) else {
                    continue;
                };
                let Some(generation) = row["generation"].as_u64() else {
                    continue;
                };
                let Some(endpoints) = row["endpoints"].as_array_mut() else {
                    continue;
                };
                for ep in endpoints {
                    if ep["route"] == "published"
                        && let Some(service) = ep["service"].as_str()
                    {
                        let timings = self
                            .routes
                            .read()
                            .expect("routes")
                            .timings(run, generation, service);
                        if let Some(sample) = timings.and_then(|t| t.snapshot()) {
                            ep["local_timings"] = sample;
                        }
                    }
                }
            }
        }
        let account = &self.account;
        let preferences = Preferences::load(account)?;
        Ok(json!({
            "csrf":csrf,"account":{"alias":account.alias,"login":account.login,"uid":account.uid},
            "health":health,
            "workspaces":workspaces,"preferences":preferences,
            "capabilities":{"lan":!health["lan"].is_null(),"tailnet":!health["tailnet_apps"].is_null(),"remote":false,"review_inbox":health["review_inbox"].is_object(),"review_guests":false}
        }))
    }

    pub(super) async fn read(self: Arc<Self>, path: String, csrf: String) -> Result<Value> {
        if path == "/api/state" {
            let health = self.dashboard_health().await?;
            let workspaces = self.list().await?;
            return spawn_blocking(move || self.state(&csrf, health, workspaces)).await?;
        }
        if path == "/api/reservations" {
            let Applied::Reservations(hostnames) = self.link.request(Action::Reservations).await?
            else {
                bail!("reserved_names_unavailable")
            };
            return Ok(json!({"hostnames":hostnames}));
        }
        if let Ok((workspace, action)) = workspace(&path)
            && let Some(s) = action.strip_prefix("visitors/")
        {
            let id = Uuid::parse_str(s)?;
            ensure!(id.to_string() == s, "invalid_share");
            let item = Catalog::open(&self.account, false)?.get(workspace)?;
            return self.visitors(&item, id).await;
        }
        if let Ok((id, "retirement")) = workspace(&path) {
            let names = self.retirement_names(id).await?;
            return spawn_blocking(move || {
                let item = Catalog::open(&self.account, false)?.get(id)?;
                retirement::review(&self.account, &item, names)
            })
            .await?;
        }
        spawn_blocking(move || self.details(&path)).await?
    }

    fn details(&self, path: &str) -> Result<Value> {
        let (id, action) = workspace(path)?;
        let catalog = Catalog::open(&self.account, false)?;
        let item = catalog.get(id)?;
        // A new run can replace the workspace's log files between browser
        // polls. Bind dashboard reads to the revision the owner is viewing.
        let logs = if let Some(rest) = action.strip_prefix("at/") {
            let (revision, target) = rest.split_once('/').context("unknown_action")?;
            ensure!(
                revision == item.revision.to_string(),
                "Checkout changed. Refresh logs."
            );
            target
        } else {
            action
        };
        if logs == "logs" || logs.starts_with("logs/") {
            private::existing_directory(&self.account.state().join("workspaces"))?;
            let result = service_logs::read(
                &catalog::runtime(&self.account, id),
                &item,
                logs.strip_prefix("logs/"),
            )?;
            ensure!(
                catalog.get(id)?.revision == item.revision,
                "Checkout changed. Refresh logs."
            );
            return Ok(result);
        }
        match action {
            "plan" => plan::review(&self.account, &item),
            _ => bail!("unknown_action"),
        }
    }

    pub(super) async fn act(
        self: &Arc<Self>,
        path: &str,
        bytes: &[u8],
        session: Session,
    ) -> Result<Value> {
        self.enrolled()?;
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        if path.starts_with("/api/devices/") {
            return self.device_action(path, bytes, session).await;
        }
        if path == "/api/preferences" {
            let prefs: Preferences = serde_json::from_slice(bytes)?;
            session.recheck().await?;
            self.browser.check(&session)?;
            prefs.save(&self.account)?;
            return Ok(json!(prefs));
        }
        let (id, action) = workspace(path)?;
        if matches!(action, "inspect-checkout" | "inspect-worktrees") {
            let siblings = action == "inspect-worktrees";
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Inspection {
                revision: i64,
            }
            static INSPECTIONS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
            let Inspection { revision } = serde_json::from_slice(bytes)?;
            let permit = INSPECTIONS
                .try_acquire()
                .map_err(|_| anyhow::anyhow!("inspection_busy"))?;
            session.recheck().await?;
            self.browser.check(&session)?;
            let account = self.account.clone();
            let result = spawn_blocking(move || -> Result<_> {
                let _permit = permit;
                let catalog = Catalog::open(&account, false)?;
                let item = catalog.get(id)?;
                let result = if siblings {
                    checkout::inspect_worktrees(&item, revision, &catalog.all(false)?)?
                } else {
                    checkout::inspect(&item, revision)?
                };
                ensure!(
                    Catalog::open(&account, false)?.get(id)? == item,
                    "workspace_changed"
                );
                Ok(result)
            })
            .await??;
            session.recheck().await?;
            self.browser.check(&session)?;
            return Ok(result);
        }
        if action == "prepare" {
            return self.prepare(id, session, bytes).await;
        }
        let Confirm { approval } = serde_json::from_slice(bytes)?;
        let Pending {
            stamp,
            command,
            origin,
            publication,
            worktree_proof,
            removal,
        } = self.browser.consume(session, id, action, &approval)?;
        let target = Target::Id(id);
        let delete_folder = matches!(command, Intent::DeleteWorktree { .. });
        match command {
            Intent::Worktree(request) => {
                worktree::apply(
                    self.clone(),
                    stamp,
                    request,
                    worktree_proof.context("review worktree first")?,
                )
                .await
            }
            Intent::Share {
                run,
                service,
                audience,
            } => {
                let (handle, revision) = publication.context("share_changed")?;
                self.share(
                    &target,
                    run,
                    &service,
                    audience,
                    Some((stamp, handle, revision)),
                )
                .await
            }
            Intent::Unshare { run, share } => {
                self.unshare(&target, Withdrawal::Grant { run, id: share }, Some(stamp))
                    .await
            }
            Intent::Visitor {
                run,
                share,
                visitor,
                decision,
            } => self.decide(id, run, share, visitor, decision, stamp).await,
            Intent::Up { digest } | Intent::Teardown { digest, .. } => {
                let run = self
                    .start(
                        &target,
                        operation::LaunchFrom::Dashboard(Box::new(stamp), &digest),
                    )
                    .await?
                    .run;
                Ok(json!({"run":run}))
            }
            Intent::Down { run } => self.down(&target, Some(run), Some(stamp)).await,
            Intent::Restart { run, service } => self.restart(id, run, service, stamp).await,
            Intent::Retire { digest } | Intent::DeleteWorktree { digest } => {
                let guards = operation::stopped_locks(&self.account, id)?;
                let item = Catalog::open(&self.account, false)?.get(id)?;
                let digest = self.reviewed_retirement(&item, &digest).await?;
                let _guards = if delete_folder {
                    self.delete_worktree(
                        guards,
                        stamp,
                        item,
                        removal.context("Review folder deletion first.")?,
                    )
                    .await?
                } else {
                    stamp.begin(self, &item).await?;
                    guards
                };
                // The approval and durable retirement intent committed together.
                // A retry can only retire this registration and its own names.
                let pending = "retirement_pending: refresh and finish retirement";
                let Applied::Retirement(names) = self
                    .link
                    .request(Action::Retire {
                        workspace: id,
                        digest: digest.clone(),
                    })
                    .await
                    .context(pending)?
                else {
                    anyhow::bail!("{pending}")
                };
                ensure!(names.retired && names.digest == digest, "{pending}");
                Catalog::open(&self.account, true)?
                    .retire(id)
                    .context(pending)?;
                Ok(json!({"retired":id, "service_definitions":names.service_definitions}))
            }
            command => {
                let agent = self.clone();
                tokio::task::spawn_blocking(move || {
                    let account = &agent.account;
                    let _guard = operation::stopped_locks(account, id)?;
                    let item = Catalog::open(account, false)?.get(id)?;
                    // This worker can wait in the blocking queue even when
                    // the originating HTTP channel has already disappeared.
                    tokio::runtime::Handle::current().block_on(stamp.begin(&agent, &item))?;
                    let w = item.checkout.resource();
                    let approved =
                        |digest: &str| item.checkout.confirmed(Some(digest)).map(|(_, m)| m);
                    match command {
                        Intent::Snapshot { digest, name } => {
                            data::snapshot(account, &w, &approved(&digest)?, &name)?;
                        }
                        Intent::Restore { digest, name } => data::restore(
                            account,
                            &w,
                            &approved(&digest)?,
                            &name,
                            &origin.context("review the snapshot source")?,
                        )?,
                        Intent::Fresh { digest, review } => {
                            data::choose_fresh(account, &w, &approved(&digest)?, &review)?
                        }
                        Intent::Setup {
                            digest,
                            generation,
                            decision,
                        } => data::resolve_setup(
                            account,
                            &w,
                            &approved(&digest)?,
                            generation,
                            decision,
                        )?,
                        _ => bail!("unknown_action"),
                    }
                    Ok(json!({"ok":true}))
                })
                .await?
            }
        }
    }
}
