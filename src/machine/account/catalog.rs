//! Each enrollment has a private index. A lease intent is durable before
//! contacting the edge. Only a confirmed release clears it. Names, labels,
//! checkout paths and branch names are never resource identifiers.
pub(super) use super::super::checkout::Checkout;
use super::super::{
    checkout::{Repository, Workspace},
    edge::store::{Allocation, Plan},
    policy::{Account, digest},
};
use crate::{
    environment::{native, supervisor::Node},
    project::{
        checkout::GitSibling,
        config::{self, Manifest},
    },
    state::{
        private,
        workspace::{Endpoint, Role, checkout_identity},
    },
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq)]
pub struct Item {
    pub checkout: Checkout,
    pub lease: Option<Uuid>,
    pub revision: i64,
    pub activated_boot: Option<String>,
    pub retiring: bool,
    launch_digest: Option<String>,
}

impl Item {
    pub fn require_live_registration(&self) -> Result<()> {
        ensure!(
            !(self.retiring && self.lease.is_some()),
            "teardown_active: inspect the final run or stop it by ID"
        );
        ensure!(
            !self.retiring,
            "retirement_pending: finish retirement in the dashboard"
        );
        Ok(())
    }
}

/// The original manifest is kept private for recovery. The current copy
/// may have changed or no longer exist by the time the owner is stopped.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    pub checkout: Checkout,
    pub allocation: Allocation,
    pub local_port: u16,
    /// The network listener always uses the main port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_port: Option<u16>,
    /// Present the environment URL first without reparsing a project on every status poll.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_service: Option<String>,
    #[serde(default)]
    pub lan_candidate: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub tailnet_candidates: std::collections::BTreeMap<String, String>,
    pub document: String,
    pub inputs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compose_digest: Option<String>,
    /// Owner-approved inventory for a one-shot final run. Never set by CLI up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teardown: Option<String>,
    pub boot: String,
}

pub fn runtime(account: &Account, workspace: Uuid) -> PathBuf {
    account
        .state()
        .join("workspaces")
        .join(workspace.to_string())
}

pub fn optional<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match path.symlink_metadata() {
        Ok(_) => Ok(Some(private::read_json(path)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn document(source: &Path) -> Result<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(source.join("parcela.yaml"))?;
    ensure!(
        file.metadata()?.is_file(),
        "expected a regular parcela.yaml"
    );
    let mut doc = String::new();
    file.take(config::MANIFEST_LIMIT as u64 + 1)
        .read_to_string(&mut doc)?;
    ensure!(
        doc.len() <= config::MANIFEST_LIMIT,
        "parcela.yaml exceeds 1 MiB"
    );
    Ok(doc)
}

impl Checkout {
    pub(super) fn candidate(
        source: &Path,
        identity: String,
        label: Option<&str>,
        data_home: Option<PathBuf>,
        manifest: &Manifest,
    ) -> Result<Self> {
        let repo = Repository::locate(source)?;
        let preview = label.is_some() || repo.linked;
        let label = if preview {
            label
                .map(str::to_owned)
                .or_else(|| {
                    repo.root
                        .file_name()?
                        .to_str()
                        .and_then(config::sanitize_label)
                })
                .context("invalid checkout label")?
        } else {
            manifest.project.name.clone()
        };
        config::dns_label(&label)?;
        let checkout = Checkout {
            id: Uuid::new_v4(),
            source: source.to_path_buf(),
            identity,
            label,
            project_id: manifest.project.id.clone(),
            vcs: repo.vcs.to_owned(),
            repository: repo.identity,
            data_home,
            role: if preview {
                Role::Preview
            } else {
                Role::Primary
            },
        };
        checkout.validate()?;
        Ok(checkout)
    }

    pub fn state(&self) -> &'static str {
        match self.source.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => "missing",
            Err(_) => "unavailable",
            Ok(_) if self.validate().is_err() => "replaced",
            Ok(_) => "verified",
        }
    }

    pub fn moved(&self, source: &Path) -> Result<(Self, Manifest)> {
        ensure!(
            checkout_identity(&self.source).ok().as_ref() != Some(&self.identity),
            "already_registered: the original checkout is still at {:?}",
            self.source
        );
        let mut checkout = self.clone();
        checkout.source = source.to_owned();
        let (_, manifest) = checkout.confirmed(None)?;
        Ok((checkout, manifest))
    }

    pub fn confirmed(&self, expected: Option<&str>) -> Result<(String, Manifest)> {
        self.validate()?;
        let text = document(&self.source)?;
        if let Some(hash) = expected {
            ensure!(
                digest(text.as_bytes()) == hash,
                "plan_changed: review the current project commands and data policy"
            );
        }
        let manifest = Manifest::parse(&text)?;
        ensure!(
            manifest.project.id == self.project_id,
            "project_changed: inspect retained data before continuing"
        );
        Ok((text, manifest))
    }

    pub fn plan(&self, manifest: &Manifest, run: Uuid) -> Plan {
        let project = &manifest.project.name;
        // Linked checkouts often have a folder like shop-docs. Keep the
        // full label for display, but put the project in a new URL once.
        let base = if self.role == Role::Primary
            || self.label == *project
            || self.label.starts_with(&format!("{project}-"))
        {
            project.clone()
        } else if self.label.ends_with(&format!("-{project}")) {
            self.label.clone()
        } else {
            format!("{}-{project}", self.label)
        };
        let services = manifest
            .services
            .iter()
            .map(|(name, service)| {
                let label = if Some(name) == manifest.default_service.as_ref() {
                    base.clone()
                } else {
                    format!("{}-{base}", service.subdomain.as_deref().unwrap_or(name))
                };
                (name.clone(), label)
            })
            .collect();
        Plan {
            workspace: self.id,
            run,
            services,
            ports: manifest.ports.clone(),
        }
    }
}

impl Launch {
    /// Freeze the candidate list with the approved launch. Recovery never
    /// adds a host to processes that started before permission was granted.
    pub(super) fn graph(
        &self,
        manifest: &Manifest,
        root: &Path,
        inputs: &native::Inputs,
        setup: bool,
    ) -> Result<Vec<Node>> {
        let workspace = self.workspace();
        if self.teardown.is_some() {
            ensure!(
                !setup
                    && self.allocation.ports.is_empty()
                    && self.allocation.endpoints.is_empty()
                    && self.compose_digest.is_none(),
                "invalid final hook allocation"
            );
            return native::teardown(manifest, &workspace, root, inputs);
        }
        native::plan(
            manifest,
            &workspace,
            root,
            &self.services(),
            &self.allocation.ports,
            inputs,
            setup,
        )
    }

    pub fn candidates(&self, inputs: &mut native::Inputs) -> Result<()> {
        for (service, (local, _)) in &self.allocation.endpoints {
            let mut origins = Vec::new();
            if self.lan_candidate {
                origins.push(local.lan()?.url(self.lan_port.unwrap_or(self.local_port)));
            }
            if let Some(candidate) = self.tailnet_candidates.get(service) {
                origins.push(candidate.clone());
            }
            if !origins.is_empty() {
                inputs.candidates.insert(service.clone(), origins);
            }
        }
        Ok(())
    }

    /// The account index pins the exact bytes prepared from the edge's
    /// allocation before the supervisor can receive permission to start.
    /// A damaged run file must not change the bindings in an account pulse.
    pub fn save(&self, account: &Account) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        ensure!(bytes.len() < 4_000_000, "saved launch too large");
        private::write_bytes(&runtime(account, self.checkout.id).join("run.json"), &bytes)?;
        Catalog::open(account, true)?.pin(self.checkout.id, self.allocation.run, &bytes)
    }

    pub fn read(account: &Account, item: &Item) -> Result<Option<Self>> {
        if item.lease.is_some() && item.launch_digest.is_none() {
            ensure!(item.activated_boot.is_none(), "missing launch digest");
            return Ok(None);
        }
        let path = runtime(account, item.checkout.id).join("run.json");
        match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        let bytes = private::read_bytes(&path, 4_000_000)?;
        if let Some(expected) = &item.launch_digest {
            ensure!(digest(&bytes) == *expected, "saved launch changed");
        }
        let launch: Self = serde_json::from_slice(&bytes)?;
        // A stopped run retains the original launch path as history. An
        // active launch must still match the current catalog path exactly.
        let mut expected = item.checkout.clone();
        if item.lease != Some(launch.allocation.run) {
            expected.source.clone_from(&launch.checkout.source);
        }
        ensure!(
            launch.checkout == expected
                && launch.allocation.workspace == item.checkout.id
                && launch.allocation.generation > 0,
            "invalid saved run"
        );
        Ok(Some(launch))
    }
    /// The supervisor's in-memory copy alone is not permission to
    /// release a newly registered command after a blocking operation.
    pub(super) fn verify_active(&self, account: &Account) -> Result<()> {
        let item = Catalog::open(account, false)?.get(self.checkout.id)?;
        ensure!(
            item.lease == Some(self.allocation.run)
                && item.retiring == self.teardown.is_some()
                && item.activated_boot.as_ref() == Some(&self.boot)
                && Self::read(account, &item).ok().flatten().as_ref() == Some(self),
            "cleanup_uncertain: active launch evidence changed"
        );
        Ok(())
    }

    pub fn services(&self) -> Vec<Endpoint> {
        self.services_at(self.local_port)
    }

    pub(super) fn services_at(&self, local_port: u16) -> Vec<Endpoint> {
        let mut services: Vec<_> = self
            .allocation
            .endpoints
            .iter()
            .map(|(service, (name, port))| Endpoint {
                service: service.clone(),
                hostname: name.hostname.clone(),
                backend_port: *port,
                public_url: name.url(local_port),
            })
            .collect();
        if let Some(primary) = &self.default_service {
            services.sort_by_key(|endpoint| &endpoint.service != primary);
        }
        services
    }
    pub fn workspace(&self) -> Workspace {
        Workspace {
            checkout: self.checkout.clone(),
            generation: self.allocation.generation,
        }
    }
}

/// Carry the exact checkout and document reviewed by the terminal or
/// dashboard until registration. Neither caller may adopt a concurrent row.
#[derive(Debug)]
pub(in crate::machine) struct Sibling {
    pub checkout: Checkout,
    pub(super) fingerprint: String,
}

impl Sibling {
    pub fn prepare(
        path: &Path,
        name: Option<&str>,
        git: Option<&GitSibling>,
        home: Option<PathBuf>,
    ) -> Result<Self> {
        let identity = checkout_identity(path)?;
        let text = document(path)?;
        if let Some(plan) = git {
            plan.verify_manifest(&text)?;
        }
        let manifest = Manifest::parse(&text)?;
        Ok(Self {
            checkout: Checkout::candidate(path, identity, name, home, &manifest)?,
            fingerprint: digest(text.as_bytes()),
        })
    }

    pub fn register(&self, account: &Account) -> Result<()> {
        self.checkout.confirmed(Some(&self.fingerprint))?;
        ensure!(
            Catalog::open(account, true)?.insert_new(&self.checkout)?,
            "workspace_changed"
        );
        private::directory(&runtime(account, self.checkout.id))
    }
}

pub struct Catalog(Connection, PathBuf);

impl Catalog {
    #[cfg(test)]
    pub(in crate::machine) fn fixture(state: &Path) -> Result<Self> {
        private::directory(state)?;
        Self::at(state, Uuid::new_v4(), true)
    }
    pub fn open(account: &Account, write: bool) -> Result<Self> {
        let state = account.state();
        private::existing_directory(&state)?;
        Self::at(&state, account.id, write)
    }

    /// Discovery may be the first CLI command on an enrollment.
    pub fn registrations(account: &Account) -> Result<Vec<Item>> {
        Self::existing(account)?.map_or_else(|| Ok(Vec::new()), |db| db.all(false))
    }

    pub(super) fn reserved(account: &Account) -> Result<usize> {
        Self::existing(account)?.map_or(Ok(0), |db| db.reservations())
    }

    pub(in crate::machine) fn existing(account: &Account) -> Result<Option<Self>> {
        let state = account.state();
        private::existing_directory(&state)?;
        if !state.join("catalog-id").try_exists()?
            && !state.join("workspaces.sqlite3").try_exists()?
            && (!state.join("workspaces").try_exists()?
                || fs::read_dir(state.join("workspaces"))?.next().is_none())
        {
            return Ok(None);
        }
        Self::open(account, false).map(Some)
    }

    fn at(state: &Path, account: Uuid, write: bool) -> Result<Self> {
        let path = state.join("workspaces.sqlite3");
        let marker = state.join("catalog-id");
        // Only the first writer initializes a catalog. A subsequently lost,
        // truncated or partially restored index is a recovery problem.
        if write && (!path.try_exists()? || !marker.try_exists()?) {
            let _guard = private::Lock::wait(&state.join("initialize.lock"))?;
            if !path.try_exists()? {
                ensure!(
                    !marker.try_exists()?,
                    "missing_workspace_registry: restore the account index"
                );
                let runtimes = state.join("workspaces");
                ensure!(
                    !runtimes.try_exists()? || fs::read_dir(&runtimes)?.next().is_none(),
                    "missing_workspace_registry: workspace records still exist"
                );
                let stage = tempfile::NamedTempFile::new_in(state)?;
                Self::initialize(stage.path(), account)?;
                stage.as_file().sync_all()?;
                stage.persist_noclobber(&path)?;
                File::open(state)?.sync_all()?;
            }
            if !marker.try_exists()? {
                // A first initialization can be interrupted between the
                // atomic database publication and this sync.
                let db = Self::connect(&path, false)?;
                let first:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM account WHERE version=4 AND id=?1) AND NOT EXISTS(SELECT 1 FROM checkouts)",[account.to_string()],|r|r.get(0))?;
                ensure!(first, "missing catalog identity");
                private::write_json(&marker, &account)?;
            }
        }
        ensure!(
            private::read_json::<Uuid>(&marker)? == account,
            "account registry belongs to a different enrollment"
        );
        let c = Self::connect(&path, write)?;
        let (version, owner): (i64, String) =
            c.query_row("SELECT version,id FROM account", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        ensure!(
            version == 4,
            "unsupported account catalog version {version}"
        );
        ensure!(
            owner == account.to_string(),
            "account registry belongs to a different enrollment"
        );
        Ok(Self(c, state.join("checkout-paths.lock")))
    }

    fn connect(path: &Path, write: bool) -> Result<Connection> {
        let file = OpenOptions::new()
            .read(true)
            .write(write)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.uid() == super::super::ipc::uid()
                && meta.nlink() == 1
                && meta.mode() & 0o7777 == 0o600,
            "unsafe account database"
        );
        let access = if write {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        let c = Connection::open_with_flags(
            path,
            access | OpenFlags::SQLITE_OPEN_NOFOLLOW | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        c.busy_timeout(Duration::from_millis(750))?;
        c.execute_batch("PRAGMA trusted_schema=OFF;")?;
        Ok(c)
    }

    fn initialize(path: &Path, account: Uuid) -> Result<()> {
        let mut c = Self::connect(path, true)?;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("CREATE TABLE account(version INTEGER PRIMARY KEY CHECK(version=4), id TEXT NOT NULL) STRICT;
            CREATE TABLE checkouts(
                id TEXT PRIMARY KEY, source TEXT NOT NULL, identity TEXT NOT NULL,
                metadata TEXT NOT NULL, lease TEXT, activated_boot TEXT,
                launch_digest TEXT CHECK(length(launch_digest)=64),
                revision INTEGER NOT NULL DEFAULT 0 CHECK(revision>=0),
                retiring INTEGER NOT NULL DEFAULT 0 CHECK(retiring IN (0,1)),
                retired INTEGER NOT NULL DEFAULT 0 CHECK(retired IN (0,1)),
                CHECK(retired=0 OR (retiring=0 AND lease IS NULL)),
                CHECK(retiring=0 OR lease IS NULL OR activated_boot IS NOT NULL),
                CHECK(activated_boot IS NULL OR (lease IS NOT NULL AND launch_digest IS NOT NULL))
            ) STRICT;
            CREATE UNIQUE INDEX live_path ON checkouts(source) WHERE retired=0;
            CREATE UNIQUE INDEX live_identity ON checkouts(identity) WHERE retired=0;")?;
        tx.execute("INSERT INTO account VALUES (4,?1)", [account.to_string()])?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    pub fn register(&mut self, source: &Path, label: Option<&str>) -> Result<Item> {
        self.register_at(source, label, None)
    }

    pub(super) fn register_at(
        &mut self,
        source: &Path,
        label: Option<&str>,
        data_home: Option<PathBuf>,
    ) -> Result<Item> {
        let identity = checkout_identity(source)?;
        let manifest = Manifest::parse(&document(source)?)?;
        let existing = || -> Result<Option<Item>> {
            let Some(item) = self.by_path(source)? else {
                return Ok(None);
            };
            item.require_live_registration()?;
            item.checkout.validate()?;
            ensure!(item.checkout.identity == identity, "workspace_changed");
            ensure!(
                item.checkout.project_id == manifest.project.id,
                "project_changed"
            );
            Ok(Some(item))
        };
        if let Some(item) = existing()? {
            return Ok(item);
        }
        let checkout = Checkout::candidate(source, identity.clone(), label, data_home, &manifest)?;
        if !self.insert_new(&checkout)? {
            if let Some(item) = existing()? {
                return Ok(item);
            }
            self.check_move(source)?;
            bail!("workspace_changed: retry with the selected checkout");
        }
        Ok(Item {
            checkout,
            lease: None,
            revision: 0,
            activated_boot: None,
            launch_digest: None,
            retiring: false,
        })
    }

    // New and reconnected paths can race a clean worktree removal. Only
    // deletion needs exclusivity. Never hold a SQLite writer while a VCS runs.
    pub(super) fn exclude_path_changes(&self) -> Result<private::Lock> {
        private::Lock::acquire(&self.1).context("Another checkout is changing. Try again.")
    }

    pub(super) fn require_separate_checkout(&self, selected: &Checkout, root: &Path) -> Result<()> {
        ensure!(
            self.all(false)?.iter().all(|item| {
                let other = &item.checkout;
                // A worktree move can leave another project registered at the
                // old path. Its pinned root still identifies this same folder.
                let same_root = selected
                    .repository
                    .as_ref()
                    .zip(other.repository.as_ref())
                    .is_some_and(|(a, b)| a.same_root(b));
                other.id == selected.id
                    || !(same_root
                        || other.source.starts_with(root)
                        || root.starts_with(&other.source))
            }),
            "This folder overlaps another registered checkout. Keep the folder."
        );
        Ok(())
    }

    fn insert_new(&self, checkout: &Checkout) -> Result<bool> {
        let _paths = private::Lock::shared_at(&self.1).context("worktree_busy")?;
        checkout.validate()?;
        let source_text = checkout
            .source
            .to_str()
            .context("non-UTF-8 checkout path")?;
        let inserted = self.0.execute(
            "INSERT OR IGNORE INTO checkouts(id,source,identity,metadata) VALUES (?1,?2,?3,?4)",
            params![
                checkout.id.to_string(),
                source_text,
                checkout.identity,
                serde_json::to_string(&checkout)?
            ],
        )?;
        Ok(inserted == 1)
    }

    fn select(&self, column: &str, value: &str) -> Result<Option<Item>> {
        let sql = format!(
            "SELECT metadata,lease,revision,activated_boot,launch_digest,retiring FROM checkouts WHERE retired=0 AND {column}=?1"
        );
        self.0
            .query_row(&sql, [value], row)
            .optional()?
            .map(decode)
            .transpose()
    }
    pub fn by_path(&self, source: &Path) -> Result<Option<Item>> {
        self.select(
            "source",
            source.to_str().context("non-UTF-8 checkout path")?,
        )
    }
    pub fn check_move(&self, source: &Path) -> Result<()> {
        if let Some(item) = self.select("identity", &checkout_identity(source)?)? {
            if item.checkout.source != source {
                item.require_live_registration()?;
            }
            let id = item.checkout.id;
            let stop = item
                .lease
                .map(|run| format!("Stop it with parcela -w {id} down --if-run {run}. "))
                .unwrap_or_default();
            ensure!(
                item.checkout.source == source,
                "checkout_moved: workspace {id} was registered at {:?}. {stop}Run parcela -w {id} reconnect . in the moved project",
                item.checkout.source
            );
        }
        Ok(())
    }

    /// The operation and owner locks exclude starts, retirement, and data
    /// operations. Reserve the destination in SQLite before changing the
    /// resource record. If interrupted before COMMIT, retry this same move.
    pub fn reconnect(
        &mut self,
        item: &Item,
        source: &Path,
        update_data: impl FnOnce(&Checkout, &Manifest) -> Result<()>,
    ) -> Result<Checkout> {
        item.require_live_registration()?;
        let previous = &item.checkout;
        let id = previous.id;
        ensure!(
            item.lease.is_none(),
            "workspace_busy: run parcela -w {id} down first"
        );
        let path = source.to_str().context("non-UTF-8 checkout path")?;
        let _paths = private::Lock::shared_at(&self.1).context("worktree_busy")?;
        let (checkout, manifest) = previous.moved(source)?;
        ensure!(
            self.by_path(source)?.is_none(),
            "path_conflict: destination is already registered"
        );
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx
            .execute(
                "UPDATE checkouts SET source=?1,metadata=?2,revision=revision+1
             WHERE id=?3 AND source=?4 AND identity=?5 AND revision=?6
             AND retired=0 AND retiring=0 AND lease IS NULL AND activated_boot IS NULL",
                params![
                    path,
                    serde_json::to_string(&checkout)?,
                    id.to_string(),
                    previous.source.to_str(),
                    previous.identity,
                    item.revision
                ],
            )
            .context("path_conflict: cannot reserve the new checkout path")?;
        ensure!(
            changed == 1,
            "workspace_changed: inspect parcela -w {id} status"
        );
        checkout.validate()?;
        update_data(&checkout, &manifest)?;
        tx.commit()
            .context("move_incomplete: verify status and retry the same reconnect")?;
        Ok(checkout)
    }
    pub fn get(&self, id: Uuid) -> Result<Item> {
        let item = self
            .select("id", &id.to_string())?
            .context("unknown_workspace")?;
        ensure!(item.checkout.id == id, "workspace identity changed");
        Ok(item)
    }
    pub fn all(&self, active: bool) -> Result<Vec<Item>> {
        let mut stmt=self.0.prepare("SELECT metadata,lease,revision,activated_boot,launch_digest,retiring FROM checkouts WHERE retired=0 AND (NOT ?1 OR lease IS NOT NULL) ORDER BY source")?;
        stmt.query_map([active], row)?.map(|r| decode(r?)).collect()
    }
    fn reservations(&self) -> Result<usize> {
        let active: i64 = self.0.query_row(
            "SELECT COUNT(*) FROM checkouts WHERE lease IS NOT NULL",
            [],
            |r| r.get(0),
        )?;
        Ok(active.try_into()?)
    }

    /// The account's optional lower limit covers pending reservations and
    /// teardown. Count and reserve under the same writer lock so competing
    /// checkouts cannot both take the last slot. The edge still enforces
    /// the administrator's quota independently.
    pub(super) fn reserve(&mut self, id: Uuid, run: Uuid, limit: Option<usize>) -> Result<()> {
        let Some(max_runs) = limit else {
            return self.intent(id, run);
        };
        let tx = rusqlite::Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        ensure!(
            self.reservations()? < max_runs,
            "personal_run_limit: max_runs is {max_runs}. Stop a run or check the account configuration"
        );
        self.intent(id, run)?;
        tx.commit()?;
        Ok(())
    }

    pub(in crate::machine) fn intent(&self, id: Uuid, run: Uuid) -> Result<()> {
        ensure!(
            self.0.execute(
                "UPDATE checkouts SET revision=revision+1,lease=?1,launch_digest=NULL WHERE id=?2 AND retired=0 AND retiring=0 AND lease IS NULL",
                params![run.to_string(), id.to_string()]
            )? == 1,
            "workspace_busy"
        );
        Ok(())
    }
    /// Called with the operation lock held. Invalidate older browser
    /// confirmations even when the following action exits early.
    pub fn advance(&self, id: Uuid, revision: i64) -> Result<()> {
        ensure!(self.0.execute("UPDATE checkouts SET revision=revision+1 WHERE id=?1 AND revision=?2 AND retired=0 AND (retiring=0 OR lease IS NOT NULL)",params![id.to_string(),revision])?==1,"workspace_changed: review the current state");
        Ok(())
    }
    /// Never queue a previously authorized dashboard action at SQLite.
    /// On contention the caller must recheck the live session before retry.
    pub(super) fn try_advance_checked(
        &mut self,
        id: Uuid,
        revision: i64,
        retiring: bool,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        self.0.busy_timeout(Duration::ZERO)?;
        let transaction =
            match rusqlite::Transaction::new_unchecked(&self.0, TransactionBehavior::Exclusive) {
                Ok(tx) => tx,
                Err(error)
                    if matches!(
                        error.sqlite_error_code(),
                        Some(
                            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                        )
                    ) =>
                {
                    return Ok(false);
                }
                Err(error) => return Err(error.into()),
            };
        if retiring {
            // Keep the path and identity reserved across a lost edge reply.
            // Only a newly confirmed retirement may retry this operation.
            ensure!(
                transaction.execute(
                    "UPDATE checkouts SET revision=revision+1,retiring=1
                     WHERE id=?1 AND revision=?2 AND retired=0 AND lease IS NULL",
                    params![id.to_string(), revision]
                )? == 1,
                "workspace_changed: review retirement again"
            );
        } else {
            self.advance(id, revision)?;
        }
        check()?;
        transaction.commit()?;
        Ok(true)
    }
    fn pin(&self, id: Uuid, run: Uuid, bytes: &[u8]) -> Result<()> {
        ensure!(
            self.0.execute(
                "UPDATE checkouts SET launch_digest=?3 WHERE id=?1 AND lease=?2 AND retired=0
             AND activated_boot IS NULL AND launch_digest IS NULL",
                params![id.to_string(), run.to_string(), digest(bytes)],
            )? == 1,
            "run_changed"
        );
        Ok(())
    }

    /// Once the owner can run the final hook, this registration can never
    /// start again. Release clears its lease but keeps retirement pending.
    pub fn activate(&self, id: Uuid, run: Uuid, boot: &str, terminal: bool) -> Result<()> {
        ensure!(
            self.0.execute(
                "UPDATE checkouts SET activated_boot=?3,retiring=?4 WHERE id=?1 AND lease=?2 AND retired=0
             AND activated_boot IS NULL AND launch_digest IS NOT NULL",
                params![id.to_string(), run.to_string(), boot, terminal],
            )? == 1,
            "run_changed"
        );
        Ok(())
    }
    pub fn release(&self, id: Uuid, run: Uuid) -> Result<()> {
        self.0.execute(
            "UPDATE checkouts SET revision=revision+1,lease=NULL,activated_boot=NULL WHERE id=?1 AND lease=?2",
            params![id.to_string(), run.to_string()],
        )?;
        Ok(())
    }
    pub fn retire(&self, id: Uuid) -> Result<()> {
        ensure!(
            self.0.execute(
                "UPDATE checkouts SET retired=1,retiring=0 WHERE id=?1 AND retiring=1 AND lease IS NULL",
                [id.to_string()]
            )? == 1,
            "workspace_busy"
        );
        Ok(())
    }
}

type Row = (
    String,
    Option<String>,
    i64,
    Option<String>,
    Option<String>,
    bool,
);
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
    ))
}
fn decode(
    (metadata, lease, revision, activated_boot, launch_digest, retiring): Row,
) -> Result<Item> {
    Ok(Item {
        checkout: serde_json::from_str(&metadata)?,
        lease: lease.map(|s| s.parse()).transpose()?,
        revision,
        activated_boot,
        launch_digest,
        retiring,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn local_names_match_whole_project_labels_and_keep_service_prefixes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().canonicalize()?;
        let manifest = Manifest::parse(
            "version: 1\nproject: pet-shop\nservices:
              web: {command: run, http: {healthcheck: /}}
              backend: {command: run, http: {subdomain: api, healthcheck: /}}",
        )?;
        for (label, expected) in [
            (None, "pet-shop"),
            (Some("pet-shop"), "pet-shop"),
            (Some("pet-shop-docs"), "pet-shop"),
            (Some("signup"), "signup-pet-shop"),
            (Some("signup-pet-shop"), "signup-pet-shop"),
            (Some("pet-shopping"), "pet-shopping-pet-shop"),
            (Some("carpet-shop"), "carpet-shop-pet-shop"),
        ] {
            let checkout =
                Checkout::candidate(&source, checkout_identity(&source)?, label, None, &manifest)?;
            let plan = checkout.plan(&manifest, Uuid::new_v4());
            assert_eq!(plan.services["web"], expected, "{label:?}");
            assert_eq!(plan.services["backend"], format!("api-{expected}"));
        }
        Ok(())
    }

    #[test]
    fn checkout_moved_during_manifest_read_cannot_be_registered() -> Result<()> {
        let state = tempfile::tempdir()?;
        let root = state.path().canonicalize()?;
        let source = root.join("checkout");
        fs::create_dir(&source)?;
        let identity = checkout_identity(&source)?;
        let manifest =
            Manifest::parse("version: 1\nproject: demo\nservices: {web: {command: run}}")?;
        fs::rename(&source, root.join("moved"))?;
        fs::create_dir(&source)?;
        assert!(Checkout::candidate(&source, identity, None, None, &manifest).is_err());
        Checkout::candidate(&source, checkout_identity(&source)?, None, None, &manifest)?;
        Ok(())
    }

    #[test]
    fn deletion_excludes_registration_and_overlapping_paths() -> Result<()> {
        let root = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let state = root.path().canonicalize()?;
        let account = Uuid::new_v4();
        let mut db = Catalog::at(&state, account, true)?;
        let mut other = Catalog::at(&state, account, true)?;
        let parent = state.join("parent");
        let child = parent.join("child");
        let sibling = state.join("sibling");
        for path in [&parent, &child, &sibling] {
            fs::create_dir(path)?;
            fs::write(
                path.join("parcela.yaml"),
                "version: 1\nproject: demo\nservices: {web: {command: run}}",
            )?;
        }
        let selected = db.register(&parent, None)?.checkout;
        let guard = db.exclude_path_changes()?;
        assert!(other.register(&child, None).is_err());
        assert!(other.by_path(&child)?.is_none());
        db.require_separate_checkout(&selected, &parent)?;
        drop(guard);
        other.register(&sibling, None)?;
        db.require_separate_checkout(&selected, &parent)?;
        let nested = other.register(&child, None)?.checkout;
        assert!(db.require_separate_checkout(&selected, &parent).is_err());
        assert!(other.require_separate_checkout(&nested, &child).is_err());
        Ok(())
    }

    #[test]
    fn moving_one_worktree_does_not_orphan_another_registered_project() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let mut db = Catalog::fixture(&root.join("state"))?;
        let main = root.join("main");
        let linked = root.join("linked");
        let control = main.join(".git/worktrees/linked");
        fs::create_dir_all(&control)?;
        fs::create_dir_all(linked.join("web"))?;
        fs::create_dir_all(linked.join("api"))?;
        fs::write(
            linked.join(".git"),
            format!("gitdir: {}", control.display()),
        )?;
        fs::write(control.join("commondir"), "../..")?;
        let back = control.join("gitdir");
        fs::write(&back, linked.join(".git").as_os_str().as_encoded_bytes())?;
        let manifest = "version: 1\nproject: demo\nservices: {web: {command: run}}";
        for project in [&main, &linked.join("web"), &linked.join("api")] {
            fs::write(project.join("parcela.yaml"), manifest)?;
        }
        db.register(&main, None)?;
        let web = db.register(&linked.join("web"), None)?;
        // The main checkout shares the object store, but has its own root.
        db.require_separate_checkout(&web.checkout, &linked)?;
        db.register(&linked.join("api"), None)?;
        let moved = root.join("moved");
        fs::rename(&linked, &moved)?;
        fs::write(&back, moved.join(".git").as_os_str().as_encoded_bytes())?;
        let web = db.reconnect(&web, &moved.join("web"), |_, _| Ok(()))?;
        assert!(db.require_separate_checkout(&web, &moved).is_err());
        Ok(())
    }

    #[test]
    fn an_existing_account_cannot_silently_get_a_new_catalog() -> Result<()> {
        let root = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let state = root.path().canonicalize()?;
        let account = Uuid::new_v4();
        let db = Catalog::at(&state, account, true)?;
        assert!(Catalog::at(&state, Uuid::new_v4(), true).is_err());
        db.0.execute_batch("DROP TABLE checkouts")?;
        drop(db);
        assert!(Catalog::at(&state, account, true)?.all(false).is_err());
        fs::remove_file(state.join("workspaces.sqlite3"))?;
        assert!(Catalog::at(&state, account, true).is_err());
        assert!(!state.join("workspaces.sqlite3").exists());
        Ok(())
    }

    #[test]
    fn launch_is_pinned_before_the_owner_can_read_or_activate_it() -> Result<()> {
        let root = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let state = root.path().canonicalize()?;
        let mut machine = crate::machine::policy::tests::fixture();
        let account = &mut machine.accounts[0];
        account.fixture_state = Some(state.clone());
        let mut db = Catalog::open(account, true)?;
        let document = "version: 1\nproject: demo\nservices:\n  worker: {command: 'echo hello'}\n";
        fs::write(state.join("parcela.yaml"), document)?;
        let checkout = db.register(&state, None)?.checkout;
        let workspace = checkout.id;
        let run = Uuid::new_v4();
        let mut launch = Launch {
            checkout,
            allocation: Allocation {
                workspace,
                run,
                generation: 1,
                endpoints: Default::default(),
                ports: Default::default(),
            },
            local_port: 1443,
            lan_port: None,
            default_service: None,
            lan_candidate: false,
            tailnet_candidates: Default::default(),
            document: document.into(),
            inputs: None,
            compose_digest: None,
            teardown: None,
            boot: "boot".into(),
        };
        let path = runtime(account, workspace).join("run.json");
        private::directory(path.parent().unwrap())?;
        db.intent(workspace, run)?;
        private::write_json(&path, &launch)?;
        assert!(Launch::read(account, &db.get(workspace)?)?.is_none());
        assert!(db.activate(workspace, run, &launch.boot, false).is_err());
        launch.save(account)?;
        assert!(Launch::read(account, &db.get(workspace)?)?.is_some());
        db.activate(workspace, run, &launch.boot, false)?;
        let saved = fs::read(&path)?;
        launch.lan_candidate = true;
        private::write_json(&path, &launch)?;
        assert!(Launch::read(account, &db.get(workspace)?).is_err());
        private::write_bytes(&path, &saved)?;
        let restored = Launch::read(account, &db.get(workspace)?)?.unwrap();
        assert!(!restored.lan_candidate);
        db.release(workspace, run)?;
        assert!(Launch::read(account, &db.get(workspace)?)?.is_some());
        db.intent(workspace, Uuid::new_v4())?;
        assert!(Launch::read(account, &db.get(workspace)?)?.is_none());
        Ok(())
    }

    #[test]
    fn final_activation_is_irreversible_even_if_the_owner_never_replies() -> Result<()> {
        let root = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let state = root.path().canonicalize()?;
        let account = Uuid::new_v4();
        let mut db = Catalog::at(&state, account, true)?;
        fs::write(
            state.join("parcela.yaml"),
            "version: 1\nproject: demo\nservices:\n  worker: {command: 'echo hello'}\n",
        )?;
        let item = db.register(&state, None)?;
        let id = item.checkout.id;
        let run = Uuid::new_v4();
        db.reserve(id, run, Some(1))?;
        assert!(db.activate(id, run, "boot", true).is_err());
        assert!(!db.get(id)?.retiring);
        db.pin(id, run, b"final")?;
        db.activate(id, run, "boot", true)?;
        let fresh = Catalog::at(&state, account, true)?;
        let active = fresh.get(id)?;
        assert!(active.retiring && active.lease == Some(run));
        assert!(active.require_live_registration().is_err());
        assert!(fresh.retire(id).is_err());
        fresh.advance(id, active.revision)?;
        fresh.release(id, run)?;
        let stopped = db.get(id)?;
        assert!(stopped.retiring && stopped.lease.is_none());
        assert!(db.reserve(id, Uuid::new_v4(), None).is_err());
        assert!(db.advance(id, stopped.revision).is_err());
        assert!(db.register(&state, None).is_err());
        db.retire(id)?;
        assert_ne!(db.register(&state, None)?.checkout.id, id);
        Ok(())
    }

    #[test]
    fn only_the_matching_run_and_review_can_change_a_lease() -> Result<()> {
        let root = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let state = root.path().canonicalize()?;
        let account = Uuid::new_v4();
        let mut db = Catalog::at(&state, account, true)?;
        fs::write(
            state.join("parcela.yaml"),
            "version: 1\nproject: demo\nservices:\n  worker: {command: 'echo hello'}\n",
        )?;
        let item = db.register(&state, None)?;
        let id = item.checkout.id;
        let run = Uuid::new_v4();
        db.advance(id, item.revision)?;
        assert!(db.advance(id, item.revision).is_err());
        assert_eq!(db.reservations()?, 0);
        db.reserve(id, run, Some(1))?;
        assert_eq!(db.reservations()?, 1);
        assert!(db.activate(id, run, "boot", false).is_err());
        assert!(db.pin(id, Uuid::new_v4(), b"wrong").is_err());
        db.pin(id, run, b"approved")?;
        assert!(db.pin(id, run, b"replacement").is_err());
        assert_eq!(db.get(id)?.launch_digest, Some(digest(b"approved")));
        assert!(db.activate(id, Uuid::new_v4(), "boot", false).is_err());
        db.activate(id, run, "boot", false)?;
        assert!(db.activate(id, run, "boot", false).is_err());
        db.release(id, Uuid::new_v4())?;
        assert_eq!(db.get(id)?.activated_boot.as_deref(), Some("boot"));
        // Opening the account after a reboot still counts the lease until
        // recovery can confirm the stop, even if the edge has no plan.
        let after_reboot = Catalog::at(&state, account, false)?;
        assert_eq!(after_reboot.reservations()?, 1);
        db.release(id, run)?;
        assert_eq!(after_reboot.reservations()?, 0);
        assert!(db.get(id)?.activated_boot.is_none());
        Ok(())
    }
}
