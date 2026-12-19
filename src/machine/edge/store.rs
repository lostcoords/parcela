//! Namespace and port decisions are machine-wide. SQLite serializes changes
//! off the HTTP path. No project path, command, session key or secret belongs
//! in this database. Losing an agent does not release any of its reservations.
use super::super::policy::{Account, Backend, EDGE_STATE, Machine};
use crate::project::config::{dns_label, sanitize_label};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs::OpenOptions,
    net::{Ipv4Addr, Ipv6Addr, TcpListener},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

/// The account chooses its workspace and run. Only the edge chooses names,
/// binding IDs, generations and ports. A retry uses the same run ID and plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub workspace: Uuid,
    pub run: Uuid,
    pub services: BTreeMap<String, String>,
    pub ports: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Name {
    pub binding: Uuid,
    pub hostname: String,
}

impl Name {
    pub fn url(&self, port: u16) -> String {
        if port == 443 {
            format!("https://{}", self.hostname)
        } else {
            format!("https://{}:{port}", self.hostname)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allocation {
    pub generation: i64,
    pub run: Uuid,
    pub workspace: Uuid,
    pub endpoints: BTreeMap<String, (Name, u16)>,
    pub ports: BTreeMap<String, u16>,
}

#[derive(Clone)]
pub struct Store {
    path: PathBuf,
    installation: Uuid,
}

fn database() -> PathBuf {
    Path::new(EDGE_STATE).join("registry.sqlite3")
}

fn connect(path: &Path, access: OpenFlags) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        access | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    conn.busy_timeout(Duration::from_millis(350))?;
    conn.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON;")?;
    Ok(conn)
}

fn check_installation(conn: &Connection, expected: Uuid) -> Result<()> {
    let id: String = conn.query_row("SELECT id FROM machine WHERE schema=1", [], |r| r.get(0))?;
    ensure!(id == expected.to_string(), "installation_changed");
    Ok(())
}

impl Store {
    pub fn open(policy: &Machine) -> Result<Self> {
        Self::at(database(), policy)
    }

    fn at(path: PathBuf, policy: &Machine) -> Result<Self> {
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let file = match options.create_new(true).mode(0o640).open(&path) {
            Ok(file) => {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o640))?;
                file
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                options.create_new(false).open(&path)?
            }
            Err(err) => return Err(err.into()),
        };
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.uid() == policy.edge_uid
                && meta.nlink() == 1
                && meta.mode() & 0o7777 == 0o640,
            "invalid edge database ownership or mode"
        );
        // DELETE journal allows a second, read-only UID to check authorization.
        // A hot journal is recovered here by the writer before serving.
        let mut conn = connect(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL;")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS machine(
                schema INTEGER PRIMARY KEY CHECK(schema=1),
                id TEXT NOT NULL, revision INTEGER NOT NULL
             ) STRICT;
             CREATE TABLE IF NOT EXISTS names(
                binding TEXT PRIMARY KEY, hostname TEXT NOT NULL UNIQUE,
                account TEXT NOT NULL, workspace TEXT NOT NULL, service TEXT NOT NULL,
                retired INTEGER NOT NULL DEFAULT 0 CHECK(retired IN (0,1)),
                UNIQUE(account,workspace,service)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS runs(
                generation INTEGER PRIMARY KEY AUTOINCREMENT,
                account TEXT NOT NULL, workspace TEXT NOT NULL, run TEXT NOT NULL,
                plan TEXT, allocation TEXT, UNIQUE(account,run)
             ) STRICT;
             CREATE UNIQUE INDEX IF NOT EXISTS active ON runs(account,workspace)
                WHERE plan IS NOT NULL;
             CREATE TABLE IF NOT EXISTS ports(
                port INTEGER PRIMARY KEY, generation INTEGER NOT NULL REFERENCES runs
             ) STRICT;
             CREATE TABLE IF NOT EXISTS removed(
                account TEXT NOT NULL, workspace TEXT NOT NULL, PRIMARY KEY(account,workspace)
             ) STRICT;",
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO machine VALUES (1, ?1, ?2)",
            params![policy.id.to_string(), i64::try_from(policy.revision)?],
        )?;
        check_installation(&tx, policy.id)?;
        apply_policy(&tx, policy)?;
        tx.commit()?;
        Ok(Self {
            path,
            installation: policy.id,
        })
    }

    fn change<T>(&self, apply: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut conn = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_installation(&tx, self.installation)?;
        let result = apply(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    pub fn sync_policy(&self, policy: &Machine) -> Result<()> {
        self.change(|tx| apply_policy(tx, policy))
    }

    pub fn names(&self) -> Result<Vec<(Uuid, Name)>> {
        let conn = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        check_installation(&conn, self.installation)?;
        let mut query = conn.prepare("SELECT account, binding, hostname FROM names WHERE retired=0 ORDER BY service, rowid DESC")?;
        let mut rows = query.query([])?;
        let mut all = Vec::new();
        while let Some(row) = rows.next()? {
            all.push((
                row.get::<_, String>(0)?.parse()?,
                Name {
                    binding: row.get::<_, String>(1)?.parse()?,
                    hostname: row.get(2)?,
                },
            ));
        }
        Ok(all)
    }

    pub fn dashboard(&self, owner: &Account) -> Result<Name> {
        self.change(|tx| reserve(tx, owner, Uuid::nil(), "", "parcela"))
    }

    pub fn prepare(&self, policy: &Machine, owner: &Account, plan: &Plan) -> Result<Allocation> {
        ensure!(
            owner.enabled && policy.account(owner.uid)? == owner,
            "account_disabled"
        );
        ensure!(
            !plan.workspace.is_nil() && !plan.run.is_nil(),
            "invalid_run"
        );
        ensure!(
            plan.services.len() + plan.ports.len() <= 64,
            "port_quota_exceeded"
        );
        let mut distinct = HashSet::new();
        for port in &plan.ports {
            dns_label(port)?;
            ensure!(distinct.insert(port), "duplicate_named_port");
        }
        for (service, label) in &plan.services {
            dns_label(service)?;
            ensure!(
                label.len() <= 253 && sanitize_label(label).is_some(),
                "invalid_service_label"
            );
        }
        let account = owner.id.to_string();
        let workspace = plan.workspace.to_string();
        let run = plan.run.to_string();
        let encoded = serde_json::to_string(plan)?;
        self.change(|tx| {
            let revision: i64 = tx.query_row("SELECT revision FROM machine", [], |r| r.get(0))?;
            ensure!(i64::try_from(policy.revision)? == revision && self.installation == policy.id, "policy_changed");
            let existing: Option<(Option<String>, Option<String>)> = tx.query_row(
                "SELECT plan,allocation FROM runs WHERE account=?1 AND run=?2",
                params![account,run], |r| Ok((r.get(0)?,r.get(1)?))
            ).optional()?;
            if let Some((original, result)) = existing {
                ensure!(original.as_ref() == Some(&encoded), "stale_or_changed_run");
                return Ok(serde_json::from_str(&result.context("missing_allocation")?)?);
            }
            ensure!(!removed(tx, &account, &workspace)?, "workspace_retired");
            let (runs, busy): (i64, bool) = tx.query_row(
                "SELECT count(*), count(*) FILTER (WHERE workspace=?2) FROM runs WHERE account=?1 AND plan IS NOT NULL",
                params![account, workspace], |r| Ok((r.get(0)?,r.get(1)?))
            )?;
            ensure!(!busy, "workspace_busy");
            ensure!(runs < i64::try_from(owner.max_runs)?, "run_quota_exceeded");
            tx.execute("INSERT INTO runs(account,workspace,run,plan) VALUES (?1,?2,?3,?4)",
                params![account,workspace,run,encoded])?;
            let generation = tx.last_insert_rowid();
            let mut ports = allocate(tx, policy.backend, policy.local.port, generation, plan.ports.len() + plan.services.len())?.into_iter();
            let mut result = Allocation { generation, run: plan.run, workspace: plan.workspace,
                endpoints: BTreeMap::new(), ports: BTreeMap::new() };
            for (service, label) in &plan.services {
                let name = reserve(tx, owner, plan.workspace, service, label)?;
                result.endpoints.insert(service.clone(), (name, ports.next().context("missing_endpoint_port")?));
            }
            result.ports.extend(plan.ports.iter().cloned().zip(ports));
            tx.execute("UPDATE runs SET allocation=?1 WHERE generation=?2", params![serde_json::to_string(&result)?,generation])?;
            Ok(result)
        })
    }

    pub fn allocation(&self, account: Uuid, run: Uuid) -> Result<Allocation> {
        let conn = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        check_installation(&conn, self.installation)?;
        let encoded: String = conn
            .query_row(
                "SELECT allocation FROM runs WHERE account=?1 AND run=?2 AND plan IS NOT NULL",
                params![account.to_string(), run.to_string()],
                |r| r.get(0),
            )
            .optional()?
            .context("run_not_reserved")?;
        Ok(serde_json::from_str(&encoded)?)
    }

    // Retain the tombstone so a delayed prepare can never run setup again.
    pub fn finish(&self, account: Uuid, run: Uuid) -> Result<()> {
        self.change(|tx| {
            let generation: Option<i64> = tx
                .query_row(
                    "SELECT generation FROM runs WHERE account=?1 AND run=?2 AND plan IS NOT NULL",
                    params![account.to_string(), run.to_string()],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(generation) = generation {
                tx.execute("DELETE FROM ports WHERE generation=?1", [generation])?;
                tx.execute(
                    "UPDATE runs SET plan=NULL, allocation=NULL WHERE generation=?1",
                    [generation],
                )?;
            }
            Ok(())
        })
    }

    pub fn retire(&self, account: Uuid, workspace: Uuid) -> Result<Vec<Name>> {
        ensure!(!workspace.is_nil(), "dashboard_reserved");
        let account = account.to_string();
        let workspace = workspace.to_string();
        self.change(|tx| {
            let active: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM runs WHERE account=?1 AND workspace=?2 AND plan IS NOT NULL)",
                params![account,workspace], |r| r.get(0))?;
            ensure!(!active, "workspace_busy");
            let mut names = Vec::new();
            let mut query = tx.prepare("SELECT binding,hostname FROM names WHERE account=?1 AND workspace=?2")?;
            let mut rows = query.query(params![account,workspace])?;
            while let Some(row) = rows.next()? {
                names.push(Name { binding: row.get::<_, String>(0)?.parse()?, hostname:row.get(1)? });
            }
            tx.execute("INSERT OR IGNORE INTO removed VALUES (?1,?2)", params![account,workspace])?;
            tx.execute("UPDATE names SET retired=1 WHERE account=?1 AND workspace=?2", params![account,workspace])?;
            Ok(names)
        })
    }
}

fn removed(tx: &Transaction<'_>, account: &str, workspace: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM removed WHERE account=?1 AND workspace=?2)",
        params![account, workspace],
        |r| r.get(0),
    )?)
}

fn apply_policy(tx: &Transaction<'_>, policy: &Machine) -> Result<()> {
    ensure!(
        tx.execute(
            "UPDATE machine SET revision=?1 WHERE id=?2 AND revision <= ?1",
            params![i64::try_from(policy.revision)?, policy.id.to_string()]
        )? == 1,
        "stale_policy"
    );
    let enabled: HashSet<String> = policy
        .accounts
        .iter()
        .filter(|a| a.enabled)
        .map(|a| a.id.to_string())
        .collect();
    let mut owners = tx.prepare("SELECT DISTINCT account FROM names WHERE retired=0")?;
    for account in owners.query_map([], |row| row.get::<_, String>(0))? {
        let account = account?;
        if !enabled.contains(&account) {
            // Enrollment IDs are never reused. The account's source and data
            // stay in place. Do not free a port while its owner may be alive.
            tx.execute("UPDATE names SET retired=1 WHERE account=?1", [account])?;
        }
    }
    Ok(())
}

/// The issuer independently checks its read-only view. Failures opening the
/// file are transient errors. Only an authoritative denial retires a key.
pub fn authorized(policy: &Machine, name: &str, binding: Uuid) -> Result<bool> {
    lookup(&database(), policy, name, binding)
}

fn lookup(path: &Path, policy: &Machine, name: &str, binding: Uuid) -> Result<bool> {
    let conn = connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check_installation(&conn, policy.id)?;
    let owner: Option<String> = conn
        .query_row(
            "SELECT account FROM names WHERE hostname=?1 AND binding=?2 AND retired=0",
            params![name, binding.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(policy
        .accounts
        .iter()
        .any(|a| a.enabled && Some(a.id.to_string()) == owner))
}

fn reserve(
    tx: &Transaction<'_>,
    owner: &Account,
    workspace: Uuid,
    service: &str,
    label: &str,
) -> Result<Name> {
    ensure!(owner.enabled, "account_disabled");
    let account = owner.id.to_string();
    let dashboard = workspace.is_nil();
    let workspace = workspace.to_string();
    let existing: Option<(String,String,bool)> = tx.query_row(
        "SELECT binding,hostname,retired FROM names WHERE account=?1 AND workspace=?2 AND service=?3",
        params![account,workspace,service], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))
    ).optional()?;
    if let Some((binding, hostname, retired)) = existing {
        ensure!(!retired, "binding_retired");
        return Ok(Name {
            binding: binding.parse()?,
            hostname,
        });
    }
    if !dashboard {
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM names WHERE account=?1 AND service!='' AND retired=0",
            [&account],
            |r| r.get(0),
        )?;
        ensure!(
            count < i64::try_from(owner.max_names)?,
            "name_quota_exceeded"
        );
    }
    // IDs are not authentication secrets. A separate random suffix avoids
    // coupling a public hostname to any private database identifier.
    let width = if dashboard { 16 } else { 10 };
    let label = sanitize_label(label).context("invalid_label")?;
    let stem = label[..label.len().min(62 - width)].trim_end_matches('-');
    for _ in 0..8 {
        let host = format!("{stem}-{}.localhost", suffix(width));
        let binding = Uuid::new_v4();
        if tx.execute("INSERT OR IGNORE INTO names(binding,hostname,account,workspace,service) VALUES (?1,?2,?3,?4,?5)",
            params![binding.to_string(),host,account,workspace,service])? == 1 {
            return Ok(Name {binding,hostname:host});
        }
    }
    bail!("name_conflict")
}

fn suffix(width: usize) -> String {
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let bytes = Sha256::digest(Uuid::new_v4().as_bytes());
    bytes
        .iter()
        .take(width)
        .map(|b| char::from(LETTERS[(b & 31) as usize]))
        .collect()
}

fn allocate(
    tx: &Transaction<'_>,
    range: Backend,
    local: u16,
    generation: i64,
    count: usize,
) -> Result<Vec<u16>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut query = tx.prepare("SELECT port FROM ports")?;
    let busy: HashSet<u16> = query
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut ports = Vec::with_capacity(count);
    let span = u32::from(range.last - range.first) + 1;
    let first = Uuid::new_v4().as_fields().0 % span;
    for step in 0..span {
        let port = range.first + ((step + first) % span) as u16;
        if port == local || busy.contains(&port) {
            continue;
        }
        let Ok(_v4) = TcpListener::bind((Ipv4Addr::LOCALHOST, port)) else {
            continue;
        };
        let Ok(_v6) = TcpListener::bind((Ipv6Addr::LOCALHOST, port)) else {
            continue;
        };
        tx.execute(
            "INSERT INTO ports VALUES (?1,?2)",
            params![port, generation],
        )?;
        ports.push(port);
        if ports.len() == count {
            return Ok(ports);
        }
    }
    bail!("no_free_backend_ports")
}

#[cfg(test)]
mod tests;
