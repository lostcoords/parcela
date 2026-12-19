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
    fs::OpenOptions,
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
        let file = OpenOptions::new()
            .read(true)
            .write(write)
            .create(write)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .mode(0o600)
            .open(&path)?;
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
        let mut c = Connection::open_with_flags(
            path,
            access | OpenFlags::SQLITE_OPEN_NOFOLLOW | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        c.busy_timeout(Duration::from_millis(750))?;
        c.execute_batch("PRAGMA trusted_schema=OFF;")?;
        if write {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch("CREATE TABLE IF NOT EXISTS account(version INTEGER PRIMARY KEY CHECK(version=1), id TEXT NOT NULL) STRICT;
                CREATE TABLE IF NOT EXISTS checkouts(
                id TEXT PRIMARY KEY, source TEXT NOT NULL, identity TEXT NOT NULL,
                metadata TEXT NOT NULL, lease TEXT, retired INTEGER NOT NULL DEFAULT 0
                ) STRICT;
                CREATE UNIQUE INDEX IF NOT EXISTS live_path ON checkouts(source) WHERE retired=0;
                CREATE UNIQUE INDEX IF NOT EXISTS live_identity ON checkouts(identity) WHERE retired=0;")?;
            tx.execute(
                "INSERT OR IGNORE INTO account VALUES (1,?1)",
                [account.to_string()],
            )?;
            tx.commit()?;
        }
        let owner: String = c.query_row("SELECT id FROM account WHERE version=1", [], |row| {
            row.get(0)
        })?;
        ensure!(
            owner == account.to_string(),
            "account registry belongs to a different enrollment"
        );
        Ok(Self(c))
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
        })
    }

    fn select(&self, column: &str, value: &str) -> Result<Option<Item>> {
        let sql = format!("SELECT metadata,lease FROM checkouts WHERE retired=0 AND {column}=?1");
        let row: Option<(String, Option<String>)> = self
            .0
            .query_row(&sql, [value], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        row.map(decode).transpose()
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
        let mut stmt=self.0.prepare("SELECT metadata,lease FROM checkouts WHERE retired=0 AND (NOT ?1 OR lease IS NOT NULL) ORDER BY source")?;
        stmt.query_map([active], |r| Ok((r.get(0)?, r.get(1)?)))?
            .map(|r| decode(r?))
            .collect()
    }
    pub fn intent(&self, id: Uuid, run: Uuid) -> Result<()> {
        ensure!(
            self.0.execute(
                "UPDATE checkouts SET lease=?1 WHERE id=?2 AND retired=0 AND lease IS NULL",
                params![run.to_string(), id.to_string()]
            )? == 1,
            "workspace_busy"
        );
        Ok(())
    }
    pub fn release(&self, id: Uuid, run: Uuid) -> Result<()> {
        self.0.execute(
            "UPDATE checkouts SET lease=NULL WHERE id=?1 AND lease=?2",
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

fn decode((metadata, lease): (String, Option<String>)) -> Result<Item> {
    Ok(Item {
        checkout: serde_json::from_str(&metadata)?,
        lease: lease.map(|s| s.parse()).transpose()?,
    })
}
