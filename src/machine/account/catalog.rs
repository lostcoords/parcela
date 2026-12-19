//! Each enrollment has a private index. A lease intent is durable before
//! contacting the edge. Only a confirmed release clears it. Names, labels,
//! checkout paths and branch names are never resource identifiers.
use super::super::{
    edge::store::{Allocation, Plan},
    policy::{Account, digest},
};
use crate::{
    project::config::{self, Manifest},
    state::{
        private,
        registry::{Endpoint, Role, Workspace, checkout_identity},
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Checkout {
    pub id: Uuid,
    pub source: PathBuf,
    pub label: String,
    pub project_id: String,
    pub role: Role,
    pub vcs: String,
    pub identity: String,
}

#[derive(Clone)]
pub struct Item {
    pub checkout: Checkout,
    pub lease: Option<Uuid>,
    pub revision: i64,
    pub activated_boot: Option<String>,
}

/// The original manifest is kept private for recovery. The current copy
/// may have changed or no longer exist by the time the owner is stopped.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    pub checkout: Checkout,
    pub allocation: Allocation,
    pub local_port: u16,
    pub document: String,
    pub inputs: Option<String>,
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
    file.take(1024 * 1024 + 1).read_to_string(&mut doc)?;
    ensure!(doc.len() <= 1024 * 1024, "parcela.yaml exceeds 1 MiB");
    Ok(doc)
}

impl Checkout {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            checkout_identity(&self.source)? == self.identity,
            "checkout_replaced: inspect the previous workspace before starting this checkout"
        );
        Ok(())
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
        ensure!(
            !manifest.has_project_sharing(),
            "remove project sharing settings before starting"
        );
        Ok((text, manifest))
    }

    pub fn plan(&self, manifest: &Manifest, run: Uuid) -> Plan {
        let base = match self.role {
            Role::Primary => manifest.project.name.clone(),
            Role::Preview => format!("{}-{}", self.label, manifest.project.name),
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

    pub fn resource(&self) -> Workspace {
        Workspace {
            id: self.id.to_string(),
            project_id: self.project_id.clone(),
            source: self.source.clone(),
            role: self.role,
            label: self.label.clone(),
            hostname: String::new(),
            generation: 0,
            vcs: self.vcs.clone(),
        }
    }
}

impl Launch {
    pub fn read(account: &Account, item: &Item) -> Result<Option<Self>> {
        let path = runtime(account, item.checkout.id).join("run.json");
        let Some(launch): Option<Self> = optional(&path)? else {
            return Ok(None);
        };
        ensure!(
            launch.checkout == item.checkout
                && launch.allocation.workspace == item.checkout.id
                && launch.allocation.generation > 0,
            "invalid saved run"
        );
        Ok(Some(launch))
    }
    pub fn services(&self) -> Vec<Endpoint> {
        self.allocation
            .endpoints
            .iter()
            .map(|(service, (name, port))| Endpoint {
                service: service.clone(),
                hostname: name.hostname.clone(),
                backend_port: *port,
                public_url: name.url(self.local_port),
            })
            .collect()
    }
    pub fn workspace(&self, manifest: &Manifest) -> Workspace {
        let mut w = self.checkout.resource();
        w.generation = self.allocation.generation;
        if let Some((name, _)) = manifest
            .default_service
            .as_ref()
            .and_then(|key| self.allocation.endpoints.get(key))
        {
            w.hostname = name.hostname.clone();
        }
        w
    }
}

pub struct Catalog(Connection);

impl Catalog {
    pub fn open(account: &Account, write: bool) -> Result<Self> {
        let state = account.state();
        private::existing_directory(&state)?;
        Self::at(&state, account.id, write)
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
                let first:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM account WHERE version=1 AND id=?1) AND NOT EXISTS(SELECT 1 FROM checkouts)",[account.to_string()],|r|r.get(0))?;
                ensure!(first, "missing catalog identity");
                private::write_json(&marker, &account)?;
            }
        }
        ensure!(
            private::read_json::<Uuid>(&marker)? == account,
            "account registry belongs to a different enrollment"
        );
        let c = Self::connect(&path, write)?;
        let owner: String = c.query_row("SELECT id FROM account WHERE version=1", [], |row| {
            row.get(0)
        })?;
        ensure!(
            owner == account.to_string(),
            "account registry belongs to a different enrollment"
        );
        Ok(Self(c))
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
        tx.execute_batch("CREATE TABLE account(version INTEGER PRIMARY KEY CHECK(version=1), id TEXT NOT NULL) STRICT;
            CREATE TABLE checkouts(
                id TEXT PRIMARY KEY, source TEXT NOT NULL, identity TEXT NOT NULL,
                metadata TEXT NOT NULL, lease TEXT, activated_boot TEXT,
                revision INTEGER NOT NULL DEFAULT 0 CHECK(revision>=0),
                retired INTEGER NOT NULL DEFAULT 0 CHECK(retired IN (0,1)),
                CHECK(activated_boot IS NULL OR lease IS NOT NULL)
            ) STRICT;
            CREATE UNIQUE INDEX live_path ON checkouts(source) WHERE retired=0;
            CREATE UNIQUE INDEX live_identity ON checkouts(identity) WHERE retired=0;")?;
        tx.execute("INSERT INTO account VALUES (1,?1)", [account.to_string()])?;
        tx.commit()?;
        Ok(())
    }

    pub fn register(&mut self, source: &Path, label: Option<&str>) -> Result<Item> {
        let identity = checkout_identity(source)?;
        let source_text = source.to_str().context("non-UTF-8 checkout path")?;
        let manifest = Manifest::parse(&document(source)?)?;
        if let Some(item) = self.by_path(source)? {
            item.checkout.validate()?;
            ensure!(
                item.checkout.project_id == manifest.project.id,
                "project_changed"
            );
            return Ok(item);
        }
        let root = source
            .ancestors()
            .find(|p| p.join(".jj").exists() || p.join(".git").exists());
        let vcs = match root {
            Some(p) if p.join(".jj").is_dir() => "jj",
            Some(_) => "git",
            _ => "directory",
        };
        let preview = label.is_some()
            || root
                .zip(config::main_checkout(source))
                .is_some_and(|(root, main)| root != main);
        let label = if preview {
            label
                .map(str::to_owned)
                .or_else(|| {
                    root.unwrap_or(source)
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
            vcs: vcs.to_owned(),
            role: if preview {
                Role::Preview
            } else {
                Role::Primary
            },
        };
        let inserted = self.0.execute(
            "INSERT OR IGNORE INTO checkouts(id,source,identity,metadata) VALUES (?1,?2,?3,?4)",
            params![
                checkout.id.to_string(),
                source_text,
                checkout.identity,
                serde_json::to_string(&checkout)?
            ],
        )?;
        if inserted == 0 {
            if let Some(item) = self.by_path(source)? {
                item.checkout.validate()?;
                return Ok(item);
            }
            bail!("checkout_moved: inspect its previous workspace before assigning a new path");
        }
        Ok(Item {
            checkout,
            lease: None,
            revision: 0,
            activated_boot: None,
        })
    }

    fn select(&self, column: &str, value: &str) -> Result<Option<Item>> {
        let sql = format!(
            "SELECT metadata,lease,revision,activated_boot FROM checkouts WHERE retired=0 AND {column}=?1"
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
    pub fn get(&self, id: Uuid) -> Result<Item> {
        let item = self
            .select("id", &id.to_string())?
            .context("unknown_workspace")?;
        ensure!(item.checkout.id == id, "workspace identity changed");
        Ok(item)
    }
    pub fn all(&self, active: bool) -> Result<Vec<Item>> {
        let mut stmt=self.0.prepare("SELECT metadata,lease,revision,activated_boot FROM checkouts WHERE retired=0 AND (NOT ?1 OR lease IS NOT NULL) ORDER BY source")?;
        stmt.query_map([active], row)?.map(|r| decode(r?)).collect()
    }
    pub fn intent(&self, id: Uuid, run: Uuid) -> Result<()> {
        ensure!(
            self.0.execute(
                "UPDATE checkouts SET revision=revision+1,lease=?1 WHERE id=?2 AND retired=0 AND lease IS NULL",
                params![run.to_string(), id.to_string()]
            )? == 1,
            "workspace_busy"
        );
        Ok(())
    }
    /// Called with the operation lock held. Invalidate older browser
    /// confirmations even when the following action exits early.
    pub fn advance(&self, id: Uuid, revision: i64) -> Result<()> {
        ensure!(self.0.execute("UPDATE checkouts SET revision=revision+1 WHERE id=?1 AND revision=?2 AND retired=0",params![id.to_string(),revision])?==1,"workspace_changed: review the current state");
        Ok(())
    }
    pub fn activate(&self, id: Uuid, run: Uuid, boot: &str) -> Result<()> {
        ensure!(self.0.execute("UPDATE checkouts SET activated_boot=?3 WHERE id=?1 AND lease=?2 AND retired=0 AND activated_boot IS NULL",params![id.to_string(),run.to_string(),boot])?==1,"run_changed");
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
                "UPDATE checkouts SET retired=1 WHERE id=?1 AND lease IS NULL",
                [id.to_string()]
            )? == 1,
            "workspace_busy"
        );
        Ok(())
    }
}

type Row = (String, Option<String>, i64, Option<String>);
fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}
fn decode((metadata, lease, revision, activated_boot): Row) -> Result<Item> {
    Ok(Item {
        checkout: serde_json::from_str(&metadata)?,
        lease: lease.map(|s| s.parse()).transpose()?,
        revision,
        activated_boot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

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
        db.intent(id, run)?;
        assert!(db.activate(id, Uuid::new_v4(), "boot").is_err());
        db.activate(id, run, "boot")?;
        assert!(db.activate(id, run, "boot").is_err());
        db.release(id, Uuid::new_v4())?;
        assert_eq!(db.get(id)?.activated_boot.as_deref(), Some("boot"));
        db.release(id, run)?;
        assert!(db.get(id)?.activated_boot.is_none());
        Ok(())
    }
}
