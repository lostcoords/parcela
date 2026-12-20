//! Durable data belongs to an enrollment and a workspace UUID. The inventory
//! stays in the developer's actual home even when machine state is retired.
//! It contains no project command text, hook environments or login material.
//!
//! The account agent holds the workspace operation and owner locks and checks
//! that no processes remain for snapshot, restore and retention decisions.
//! A snapshot cannot confer ownership of an existing data directory.

pub mod compose;
mod inventory;
mod retained;
pub use retained::Retained;

use super::{checkout::Workspace, policy::Account};
use crate::{
    environment::data::{Usage, usage},
    project::{
        config::{Data, Manifest},
        snapshots::{self, Info, Snapshot},
    },
    state::{private, workspace::checkout_identity},
};
use anyhow::{Context, Result, ensure};
use inventory::Inventory;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(crate) fn home_workspace(home: &Path, id: Uuid) -> PathBuf {
    home.join(".local/share/parcela/workspaces")
        .join(id.to_string())
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "status")]
pub enum Setup {
    Fresh,
    Pending { generation: i64 },
    Complete { generation: i64 },
}

/// Explicit choices after inspecting an interrupted setup and its data.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Completed,
    Retry,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub id: Uuid,
    pub enrollment: Uuid,
    pub project: String,
    pub source: PathBuf,
    pub data: PathBuf,
    pub declared: Data,
    pub setup: Setup,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reviewed_retention: Option<String>,
    pub snapshots: BTreeMap<String, String>,
    pub restored_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compose: Option<compose::Binding>,
    pub generation: i64,
    checkout_identity: String,
    data_identity: String,
    runtime_identity: String,
}

impl Resource {
    /// Reserved for this resource across starts, branch changes and aliases.
    pub fn compose_project(&self) -> String {
        format!("parcela-{}", self.id.simple())
    }
}

#[derive(Debug, Serialize)]
pub struct Preview {
    pub directory: PathBuf,
    pub resource: Option<Resource>,
    pub retained: Vec<Retained>,
    pub retention_review: Option<String>,
    pub usage: Option<Usage>,
    pub teardown: Option<Teardown>,
    restore_options: Vec<RestoreOption>,
}

#[derive(Debug, Serialize)]
struct RestoreOption {
    name: String,
    workspace: Uuid,
    path: PathBuf,
}

#[derive(Debug, Serialize)]
pub struct Teardown {
    pub command: String,
    pub review: Option<String>,
}

/// A setup decision is saved before the first command can run. A crash
/// after this point remains uncertain until the original graph records
/// successful completion or its owner explicitly resolves the interruption.
pub struct Start {
    inventory: Inventory,
    id: Uuid,
    data: PathBuf,
    generation: i64,
    setup: bool,
}

impl Start {
    pub fn setup(&self) -> bool {
        self.setup
    }

    /// A host dependency may have delayed setup long after reservation.
    /// Keep the inventory locked until the supervisor releases the command.
    pub fn authorize_setup(
        &self,
        workspace: &Workspace,
        manifest: &Manifest,
    ) -> Result<private::Lock> {
        let lock = self.inventory.lock()?;
        let view = self.inventory.inspect(workspace, manifest)?;
        let generation = self.generation;
        ensure!(
            self.setup
                && workspace.generation == generation
                && view
                    .resource
                    .as_ref()
                    .is_some_and(|record| record.id == self.id
                        && record.data == self.data
                        && record.generation == generation
                        && record.setup == Setup::Pending { generation }),
            "setup decision changed, inspect the workspace again"
        );
        view.allow_setup()?;
        Ok(lock)
    }

    /// Invoke only for a durably recorded exit status of zero, including
    /// when adopting that child's record after a supervisor crash.
    pub fn setup_completed(&self) -> Result<()> {
        if !self.setup {
            return Ok(());
        }
        let _lock = self.inventory.lock()?;
        let mut record = self
            .inventory
            .get(self.id)?
            .context("missing data inventory")?;
        let generation = self.generation;
        ensure!(
            record.generation == generation
                && record.enrollment == self.inventory.enrollment
                && record.data == self.data
                && (record.setup == Setup::Pending { generation }
                    || record.setup == Setup::Complete { generation }),
            "setup completion belongs to an earlier run"
        );
        self.inventory.check_paths(record.id, Some(&record))?;
        record.setup = Setup::Complete { generation };
        self.inventory.save(&record)
    }
}

pub fn inventory(account: &Account) -> Result<Vec<Resource>> {
    Inventory::open(account)?.list()
}

/// The checkout and its data may be missing. Match the original claim
/// without visiting either path, scanning other records or acquiring a lock.
pub(super) fn retirement(
    account: &Account,
    workspace: &Workspace,
) -> Result<Option<serde_json::Value>> {
    Inventory::open(account)?.retirement(workspace)
}

impl Inventory {
    fn retirement(&self, workspace: &Workspace) -> Result<Option<serde_json::Value>> {
        let checkout = &workspace.checkout;
        let id = checkout.id;
        let parent = self.data_parent(workspace)?;
        let Some(record) = self.get(id)? else {
            return Ok(None);
        };
        ensure!(
            record.enrollment == self.enrollment
                && record.project == checkout.project_id
                && record.checkout_identity == checkout.identity
                && record.source == checkout.source
                && record.data == parent.join("data"),
            "data record does not match the registration"
        );
        let compose = record
            .compose
            .as_ref()
            .map(|c| c.recorded(&record))
            .transpose()?;
        Ok(Some(serde_json::json!({
            "data": record.data, "declared": record.declared,
            "snapshots": record.snapshots.keys().collect::<Vec<_>>(),
            "compose": compose
        })))
    }
}

/// Rebind the path of this exact checkout while its operation and owner
/// locks are held. Never move files, initialize data or change setup state.
pub(super) fn reconnect(
    account: &Account,
    previous: &Path,
    workspace: &Workspace,
    manifest: &Manifest,
) -> Result<()> {
    Inventory::open(account)?.reconnect(previous, workspace, manifest)
}

/// A read-only check, repeated under the inventory lock by begin().
pub fn preflight(account: &Account, workspace: &Workspace, manifest: &Manifest) -> Result<()> {
    let view = Inventory::open(account)?.inspect(workspace, manifest)?;
    view.allow_start()?;
    ensure!(
        manifest.compose().is_some() || view.resource.is_none_or(|r| r.compose.is_none()),
        "compose_retained: inspect this workspace's recorded dependencies before removing Compose"
    );
    Ok(())
}

/// Call exactly once on a fresh run after port assignment and configuration
/// validation, before Supervisor::new creates directories or starts hooks.
pub fn begin(
    account: &Account,
    workspace: &Workspace,
    manifest: &Manifest,
    authorize: impl FnOnce() -> Result<()>,
) -> Result<Start> {
    Inventory::open(account)?.begin_checked(workspace, manifest, authorize)
}

/// Recover the original graph without starting a missing setup child.
/// Recovery never creates a new claim or changes a setup decision.
pub fn recover(account: &Account, workspace: &Workspace, manifest: &Manifest) -> Result<Start> {
    Inventory::open(account)?.recover(workspace, manifest)
}

/// Resolve only the reviewed generation while the workspace is stopped.
/// Retry permits a new setup on the next explicit up. No hooks run here.
pub fn resolve_setup(
    account: &Account,
    workspace: &Workspace,
    manifest: &Manifest,
    generation: i64,
    decision: Resolution,
) -> Result<()> {
    Inventory::open(account)?.resolve_setup(workspace, manifest, generation, decision)
}

pub fn preview(account: &Account, workspace: &Workspace, manifest: &Manifest) -> Result<Preview> {
    Inventory::open(account)?.preview(workspace, manifest)
}

impl Inventory {
    fn preview(&self, workspace: &Workspace, manifest: &Manifest) -> Result<Preview> {
        let view = self.inspect(workspace, manifest)?;
        let mut restore_options = Vec::new();
        if view.resource.is_none() && view.retained.is_empty() {
            // Suggestions are optional. Review and restore independently recheck
            // the selected name even if a different snapshot has gone missing.
            for name in &view.snapshot_names {
                if let Ok(origin) = self.review_source(workspace, manifest, name) {
                    restore_options.push(RestoreOption {
                        name: name.clone(),
                        workspace: origin.workspace,
                        path: origin.path,
                    });
                }
            }
            restore_options.sort_by(|a, b| a.name.cmp(&b.name));
        }
        let usage = view.resource.as_ref().map(|r| usage(&r.data));
        Ok(Preview {
            directory: view.directory(),
            teardown: view.teardown(manifest)?,
            retention_review: view.review()?.map(|r| r.token),
            resource: view.resource,
            retained: view.retained,
            usage,
            restore_options,
        })
    }
}

impl inventory::View {
    fn teardown(&self, manifest: &Manifest) -> Result<Option<Teardown>> {
        let Some(hook) = &manifest.hooks.teardown else {
            return Ok(None);
        };
        // Never hand a retained or unclaimed directory to a cleanup hook.
        // The project owns external effects. Inventory records no secrets.
        let review = if let Some(record) = self.resource.as_ref()
            && record.generation > 0
            && record.declared == manifest.data
            && (manifest.hooks.setup.is_none() || matches!(record.setup, Setup::Complete { .. }))
            && manifest.compose().is_none()
            && record.compose.is_none()
            && self.allow_start().is_ok()
        {
            Some(super::policy::digest(&serde_json::to_vec(&(
                record,
                &self.retained,
            ))?))
        } else {
            None
        };
        Ok(Some(Teardown {
            command: hook.command.clone(),
            review,
        }))
    }
}

/// Hold the same inventory lock used for setup across the final command gate.
pub(super) fn authorize_teardown(
    account: &Account,
    workspace: &Workspace,
    manifest: &Manifest,
    expected: &str,
) -> Result<private::Lock> {
    let inventory = Inventory::open(account)?;
    let lock = inventory.lock()?;
    let review = inventory.inspect(workspace, manifest)?.teardown(manifest)?;
    ensure!(
        review.and_then(|plan| plan.review).as_deref() == Some(expected),
        "teardown_changed: review the registered data and project again"
    );
    Ok(lock)
}

/// Record the owner's review of all matching storage. Reserve a new directory
/// only on the first decision. Never replace existing data or run setup.
pub fn choose_fresh(
    account: &Account,
    workspace: &Workspace,
    manifest: &Manifest,
    review: &str,
) -> Result<()> {
    Inventory::open(account)?.choose_fresh(workspace, manifest, review)
}

pub fn snapshot(
    account: &Account,
    workspace: &Workspace,
    manifest: &Manifest,
    name: &str,
) -> Result<Info> {
    Inventory::open(account)?.snapshot(workspace, manifest, name)
}

/// A project label only locates a candidate. A transfer requires review
/// of the exact source workspace, recorded path and snapshot contents.
#[derive(Clone, Debug, Serialize, Eq, PartialEq)]
pub struct SnapshotOrigin {
    pub workspace: Uuid,
    pub path: PathBuf,
    pub seal: String,
}

pub fn review_source(
    account: &Account,
    workspace: &Workspace,
    manifest: &Manifest,
    name: &str,
) -> Result<SnapshotOrigin> {
    Inventory::open(account)?.review_source(workspace, manifest, name)
}

pub fn restore(
    account: &Account,
    workspace: &Workspace,
    manifest: &Manifest,
    name: &str,
    expected: &SnapshotOrigin,
) -> Result<()> {
    Inventory::open(account)?.restore(workspace, manifest, name, expected)
}

impl Inventory {
    #[cfg(test)]
    fn begin(self, workspace: &Workspace, manifest: &Manifest) -> Result<Start> {
        self.begin_checked(workspace, manifest, || Ok(()))
    }

    fn begin_checked(
        self,
        workspace: &Workspace,
        manifest: &Manifest,
        authorize: impl FnOnce() -> Result<()>,
    ) -> Result<Start> {
        let _lock = self.lock()?;
        let generation = workspace.generation;
        ensure!(generation > 0, "missing workspace generation");
        let view = self.inspect(workspace, manifest)?;
        view.allow_start()?;
        let mut record = match view.resource {
            Some(record) => record,
            None => {
                // Claim creates a directory. Keep its ownership recorded
                // even if the final authority check cancels this start.
                let record = self.claim(workspace, manifest, None)?;
                self.save(&record)?;
                record
            }
        };
        ensure!(generation > record.generation, "stale workspace generation");
        let setup = manifest.hooks.setup.is_some() && record.setup == Setup::Fresh;
        // Recheck stop and enrollment after any dependency probe and wait
        // for the inventory lock, immediately before recording setup.
        authorize()?;
        if setup {
            record.setup = Setup::Pending { generation };
        }
        record.generation = generation;
        record.declared = manifest.data.clone();
        self.save(&record)?;
        Ok(Start {
            inventory: self,
            id: record.id,
            data: record.data,
            generation,
            setup,
        })
    }

    fn recover(self, workspace: &Workspace, manifest: &Manifest) -> Result<Start> {
        let _lock = self.lock()?;
        let record = self
            .inspect(workspace, manifest)?
            .resource
            .context("missing data inventory")?;
        let generation = workspace.generation;
        ensure!(
            generation > 0 && generation == record.generation,
            "stale workspace generation"
        );
        let setup = record.setup == Setup::Pending { generation }
            || record.setup == Setup::Complete { generation };
        ensure!(
            !setup || manifest.hooks.setup.is_some(),
            "missing recorded setup hook"
        );
        Ok(Start {
            inventory: self,
            id: record.id,
            data: record.data,
            generation,
            setup,
        })
    }

    fn resolve_setup(
        &self,
        workspace: &Workspace,
        manifest: &Manifest,
        generation: i64,
        decision: Resolution,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let mut record = self
            .inspect(workspace, manifest)?
            .resource
            .context("missing data inventory")?;
        ensure!(
            generation > 0
                && generation == record.generation
                && record.setup == Setup::Pending { generation },
            "setup decision changed, inspect the workspace again"
        );
        record.setup = match decision {
            Resolution::Completed => Setup::Complete { generation },
            Resolution::Retry => Setup::Fresh,
        };
        self.save(&record)
    }

    fn choose_fresh(
        &self,
        workspace: &Workspace,
        manifest: &Manifest,
        expected: &str,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let view = self.inspect(workspace, manifest)?;
        let review = view
            .review()?
            .filter(|r| r.token == expected)
            .context("retained data changed, inspect it again before confirming")?;
        let mut record = match view.resource {
            Some(record) => record,
            None => self.claim(workspace, manifest, None)?,
        };
        record.reviewed_retention = Some(review.matches);
        self.save(&record)
    }

    fn snapshot(&self, workspace: &Workspace, manifest: &Manifest, name: &str) -> Result<Info> {
        let record = self
            .inspect(workspace, manifest)?
            .resource
            .context("no workspace data to save")?;
        let parent = record.data.parent().context("missing data parent")?;
        let checkout = workspace.verified()?;
        let id = checkout.id.to_string();
        let info =
            snapshots::save_stopped(&self.state, parent, manifest, &id, &checkout.source, name)?;
        let snapshot = Snapshot::open(&self.state, manifest, name)?;
        let (origin, seal) = snapshot.provenance()?;
        ensure!(origin == id, "snapshot source changed");
        let _lock = self.lock()?;
        let mut current = self
            .inspect(workspace, manifest)?
            .resource
            .context("ownership changed")?;
        ensure!(
            current.generation == record.generation,
            "workspace changed during capture"
        );
        current.snapshots.insert(name.to_owned(), seal);
        self.save(&current)?;
        Ok(info)
    }

    fn review_source(
        &self,
        workspace: &Workspace,
        manifest: &Manifest,
        name: &str,
    ) -> Result<SnapshotOrigin> {
        let snapshot = Snapshot::open(&self.state, manifest, name)?;
        self.source(workspace, &snapshot, name)
    }

    fn source(
        &self,
        workspace: &Workspace,
        snapshot: &Snapshot,
        name: &str,
    ) -> Result<SnapshotOrigin> {
        self.check_home(workspace)?;
        let (origin, seal) = snapshot.provenance()?;
        let source = self
            .get(Uuid::parse_str(origin)?)?
            .context("unknown snapshot owner")?;
        ensure!(
            source.enrollment == self.enrollment
                && source.project == workspace.checkout.project_id
                && source.snapshots.get(name) == Some(&seal),
            "snapshot does not belong to this account and project"
        );
        Ok(SnapshotOrigin {
            workspace: source.id,
            path: source.source,
            seal,
        })
    }

    fn restore(
        &self,
        workspace: &Workspace,
        manifest: &Manifest,
        name: &str,
        expected: &SnapshotOrigin,
    ) -> Result<()> {
        let publish = self.prepare_restore(workspace, manifest, name, expected)?;
        publish()
    }

    /// Stage the copy without holding the inventory lock. The returned
    /// action rechecks its original source and destination before publication.
    fn prepare_restore(
        &self,
        workspace: &Workspace,
        manifest: &Manifest,
        name: &str,
        expected: &SnapshotOrigin,
    ) -> Result<impl FnOnce() -> Result<()>> {
        let view = self.inspect(workspace, manifest)?;
        view.allow_start()?;
        ensure!(
            view.resource.is_none(),
            "restore requires a fresh workspace without data"
        );
        let snapshot = Snapshot::open(&self.state, manifest, name)?;
        ensure!(
            &self.source(workspace, &snapshot, name)? == expected,
            "snapshot source changed, review the transfer again"
        );
        let runtime = self.runtime(view.id);
        let parent = self.prepare_parent(workspace)?;
        let pinned = checkout_identity(&runtime)?;
        let destination = checkout_identity(&parent)?;
        let staged = snapshot.stage_restore(&parent, manifest)?;
        Ok(move || {
            let _lock = self.lock()?;
            let current = self.inspect(workspace, manifest)?;
            current.allow_start()?;
            ensure!(
                current.resource.is_none()
                    && checkout_identity(&runtime)? == pinned
                    && checkout_identity(&parent)? == destination,
                "workspace changed during restore, no data restored"
            );
            ensure!(
                &self.source(workspace, &snapshot, name)? == expected,
                "snapshot ownership changed during restore"
            );
            staged.publish()?;
            let record = self.claim(workspace, manifest, Some(name))?;
            self.save(&record)
        })
    }
}

#[cfg(test)]
mod tests;
