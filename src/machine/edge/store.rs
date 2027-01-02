//! Namespace and port decisions are machine-wide. SQLite serializes changes
//! off the HTTP path. No project path, command, session key or secret belongs
//! in this database. Losing an agent does not release any of its reservations.
use super::super::policy::{Account, Backend, EDGE_STATE, MAINTENANCE, Machine, STATE};
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
use crate::ingress::grant::Known;
use crate::project::config::{dns_label, sanitize_label};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::{self, File},
    os::unix::fs::{MetadataExt, PermissionsExt},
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
    /// A candidate is only a launch input. The edge must independently
    /// authorize this exact reservation, certificate and listener at share.
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    pub fn tailnet(&self, owner: Uuid, policy: &crate::machine::policy::Tailnet) -> Result<Self> {
        use crate::machine::policy::Naming;
        ensure!(policy.apps.contains(&owner), "tailnet_not_permitted");
        ensure!(
            valid_assignment(owner, self.binding, &self.hostname, false),
            "wrong_app_assignment"
        );
        let (stem, tag) = self
            .hostname
            .strip_suffix(".localhost")
            .and_then(|label| label.rsplit_once('-'))
            .context("wrong_app_assignment")?;
        let hostname = match policy.names {
            Naming::Services => {
                let (_, suffix) = policy
                    .device
                    .fqdn
                    .split_once('.')
                    .context("invalid_device")?;
                format!("app-{tag}.{suffix}")
            }
            Naming::Domains => {
                let suffix = &policy.zones.get(&owner).context("no_app_zone")?.suffix;
                // Keep the public suffix intact even on a long custom zone.
                let room = 253usize
                    .checked_sub(suffix.len() + tag.len() + 2)
                    .filter(|width| *width > 0)
                    .context("zone_too_long")?;
                let stem = stem[..stem.len().min(room)].trim_end_matches('-');
                format!("{stem}-{tag}.{suffix}")
            }
        };
        ensure!(
            hostname.len() <= 253 && hostname != policy.device.fqdn,
            "invalid_app_name"
        );
        Ok(Self {
            binding: self.binding,
            hostname,
        })
    }

    pub fn lan(&self) -> Result<Self> {
        let label = self
            .hostname
            .strip_suffix(".localhost")
            .context("invalid local reservation")?;
        dns_label(label)?;
        Ok(Self {
            binding: self.binding,
            hostname: format!("{label}.local"),
        })
    }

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

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
fn digest_bytes(text: &str) -> Result<[u8; 32]> {
    ensure!(text.len() == 64 && text.is_ascii(), "invalid_guest");
    let mut bytes = [0; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)?;
    }
    Ok(bytes)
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

// Only create databases inside a protected staging directory. Never open
// edge-owned SQLite files, attached journals or sidecars as administrator.
fn initialize(path: &Path, policy: &Machine) -> Result<()> {
    let mut conn = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE machine(
                schema INTEGER PRIMARY KEY CHECK(schema=1),
                id TEXT NOT NULL, revision INTEGER NOT NULL, boot TEXT NOT NULL
             ) STRICT;
             CREATE TABLE names(
                binding TEXT PRIMARY KEY, hostname TEXT NOT NULL UNIQUE,
                account TEXT NOT NULL, workspace TEXT NOT NULL, service TEXT NOT NULL,
                retired INTEGER NOT NULL DEFAULT 0 CHECK(retired IN (0,1)),
                UNIQUE(account,workspace,service)
             ) STRICT;
             CREATE TABLE runs(
                generation INTEGER PRIMARY KEY AUTOINCREMENT,
                account TEXT NOT NULL, workspace TEXT NOT NULL, run TEXT NOT NULL,
                plan TEXT, allocation TEXT, closing INTEGER NOT NULL DEFAULT 0, UNIQUE(account,run)
             ) STRICT;
             CREATE UNIQUE INDEX active ON runs(account,workspace)
                WHERE plan IS NOT NULL;
             CREATE TABLE ports(
                port INTEGER PRIMARY KEY, generation INTEGER NOT NULL REFERENCES runs
             ) STRICT;
             CREATE TABLE removed(
                account TEXT NOT NULL, workspace TEXT NOT NULL, PRIMARY KEY(account,workspace)
             ) STRICT;",
    )?;
    tx.execute(
        "INSERT INTO machine VALUES (1, ?1, ?2, ?3)",
        params![
            policy.id.to_string(),
            i64::try_from(policy.revision)?,
            crate::process::boot_id()?
        ],
    )?;

    tx.commit()?;
    Ok(())
}

pub fn provision(policy: &Machine) -> Result<()> {
    use std::os::fd::AsRawFd;
    let path = database();
    match fs::symlink_metadata(&path) {
        Ok(_) => return validate(policy),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let tmp = tempfile::NamedTempFile::new_in(MAINTENANCE)?;
    initialize(tmp.path(), policy)?;
    let file = tmp.as_file();
    // SAFETY: the file is open and its parent is still administrator-only.
    ensure!(
        unsafe { libc::fchown(file.as_raw_fd(), policy.edge_uid, policy.issuer_uid) } == 0,
        "could not assign registry ownership"
    );
    file.set_permissions(fs::Permissions::from_mode(0o640))?;
    file.sync_all()?;
    tmp.persist_noclobber(&path)?;
    File::open(EDGE_STATE)?.sync_all()?;
    validate(policy)
}

pub fn validate(policy: &Machine) -> Result<()> {
    let meta = fs::symlink_metadata(database())
        .context("missing_registry: recover the machine database")?;
    ensure!(meta.gid() == policy.issuer_uid, "wrong registry group");
    validate_metadata(&meta, policy)
}

fn validate_metadata(meta: &fs::Metadata, policy: &Machine) -> Result<()> {
    ensure!(
        meta.is_file()
            && meta.uid() == policy.edge_uid
            && meta.nlink() == 1
            && meta.mode() & 0o7777 == 0o640
            && meta.len() > 0,
        "invalid registry file, size or ownership"
    );
    Ok(())
}

impl Store {
    pub fn open(policy: &Machine) -> Result<Self> {
        validate(policy)?;
        Self::at(database(), policy)
    }

    fn at(path: PathBuf, policy: &Machine) -> Result<Self> {
        validate_metadata(&fs::symlink_metadata(&path)?, policy)?;
        // Only the edge opens a writable file. Recover any hot journal
        // without creating a missing registry, table or identity.
        let mut conn = connect(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.execute_batch("PRAGMA synchronous=FULL;")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_installation(&tx, policy.id)?;
        ensure!(
            tx.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok"
                && !tx.prepare("PRAGMA foreign_key_check")?.exists([])?,
            "corrupt_registry"
        );
        ensure!(tx.query_row("SELECT count(*) FROM sqlite_schema WHERE (type='table' AND name IN ('machine','names','runs','ports','removed')) OR (type='index' AND name='active')",[],|r|r.get::<_,i64>(0))?==6,"incomplete_registry");
        // Services use the ten-character token immediately before
        // ".localhost". Reserve it irrespective of the checkout stem or
        // enrollment. Retiring the local hostname never frees its token.
        tx.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS endpoint_tokens
            ON names(substr(hostname,-20,10)) WHERE service!='';
            CREATE TABLE IF NOT EXISTS service_assignments(
                binding TEXT PRIMARY KEY REFERENCES names(binding)
            ) STRICT;
            CREATE TABLE IF NOT EXISTS guests(
                token TEXT PRIMARY KEY, peer TEXT NOT NULL,
                binding TEXT NOT NULL REFERENCES names(binding)
            ) STRICT;",
        )?;
        let boot: String = tx.query_row("SELECT boot FROM machine", [], |r| r.get(0))?;
        let current = crate::process::boot_id()?;
        let old = Uuid::parse_str(&boot)?;
        let now = Uuid::parse_str(&current)?;
        ensure!(!old.is_nil() && !now.is_nil(), "invalid_boot_id");
        if old != now {
            // No user processes survive a verified boot change. This also
            // clears quarantined leases for disabled or removed accounts.
            tx.execute_batch("DELETE FROM ports; UPDATE runs SET plan=NULL,allocation=NULL WHERE plan IS NOT NULL;")?;
            tx.execute("UPDATE machine SET boot=?1", [current])?;
        }
        apply_policy(&tx, policy)?;
        tx.commit()?;
        Ok(Self {
            path,
            installation: policy.id,
        })
    }

    /// Closing and worker-only runs both hold live reservations until Finish.
    pub(super) fn active_accounts(&self) -> Result<BTreeSet<Uuid>> {
        let conn = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        check_installation(&conn, self.installation)?;
        let mut query =
            conn.prepare("SELECT DISTINCT account FROM runs WHERE plan IS NOT NULL LIMIT 1025")?;
        let mut ids = BTreeSet::new();
        for id in query.query_map([], |row| row.get::<_, String>(0))? {
            let id = Uuid::parse_str(&id?)?;
            ensure!(
                !id.is_nil() && ids.insert(id) && ids.len() <= 1024,
                "invalid active accounts"
            );
        }
        Ok(ids)
    }

    fn change<T>(&self, apply: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut conn = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_installation(&tx, self.installation)?;
        let result = apply(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    fn maintenance_guard(&self, account: Uuid) -> Result<crate::state::private::Lock> {
        let dir = if self.path == database() {
            Path::new(STATE)
        } else {
            self.path.parent().context("registry directory")?
        };
        super::maintenance::guard(dir, self.installation, account)
    }

    pub fn sync_policy(&self, policy: &Machine) -> Result<()> {
        self.change(|tx| apply_policy(tx, policy))
    }

    /// Browsers the owner approved for one app, newest first.
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    pub(super) fn guests(&self, binding: Uuid) -> Result<Vec<Known>> {
        let conn = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        check_installation(&conn, self.installation)?;
        let mut query =
            conn.prepare("SELECT peer, token FROM guests WHERE binding=?1 ORDER BY rowid DESC")?;
        let rows = query.query_map([binding.to_string()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|row| {
            let (peer, token) = row?;
            Ok(Known {
                peer,
                token: digest_bytes(&token)?,
            })
        })
        .collect()
    }

    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    pub(super) fn remember(&self, binding: Uuid, guest: &Known) -> Result<()> {
        let id = binding.to_string();
        self.change(|tx| {
            tx.execute(
                "INSERT INTO guests(token,peer,binding) VALUES (?1,?2,?3)",
                params![hex(&guest.token), guest.peer, id],
            )?;
            // A browser that lost its cookie asks again and leaves a row.
            tx.execute(
                "DELETE FROM guests WHERE binding=?1 AND rowid NOT IN
                 (SELECT rowid FROM guests WHERE binding=?1 ORDER BY rowid DESC LIMIT 64)",
                [&id],
            )?;
            Ok(())
        })
    }

    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    pub(super) fn forget(&self, binding: Uuid, guest: &Known) -> Result<()> {
        self.change(|tx| {
            tx.execute(
                "DELETE FROM guests WHERE token=?1 AND binding=?2",
                params![hex(&guest.token), binding.to_string()],
            )?;
            Ok(())
        })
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

    /// Local short names by binding. Loopback has one namespace for everybody.
    pub fn short_names(&self) -> Result<HashMap<Uuid, String>> {
        let conn = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        check_installation(&conn, self.installation)?;
        Ok(short_names(&conn, None)?
            .into_iter()
            .map(|(stem, name)| (name.binding, format!("{stem}.localhost")))
            .collect())
    }

    /// A private domain belongs to one account, so only its own apps compete.
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    pub fn short_name(&self, owner: Uuid, binding: Uuid) -> Result<Option<String>> {
        let conn = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        check_installation(&conn, self.installation)?;
        Ok(short_names(&conn, Some(owner))?
            .into_iter()
            .find_map(|(stem, name)| (name.binding == binding).then_some(stem)))
    }

    pub fn dashboard(&self, owner: &Account) -> Result<Name> {
        self.change(|tx| reserve(tx, owner, Uuid::nil(), "", "parcela", suffix))
    }

    /// Mirror the admission counts in a single read-only snapshot. Keep
    /// closing and worker-only runs, omit retired names and the dashboard.
    pub(super) fn usage(&self, owner: Uuid, revision: u64) -> Result<(usize, usize, Option<Name>)> {
        let conn = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let (runs, names, dashboard) = conn.query_row(
            "SELECT
                (SELECT count(*) FROM runs WHERE account=?1 AND plan IS NOT NULL),
                (SELECT count(*) FROM names WHERE account=?1 AND service!='' AND retired=0),
                binding, hostname
             FROM machine LEFT JOIN names
               ON account=?1 AND workspace=?2 AND service='' AND retired=0
             WHERE machine.id=?3 AND machine.revision=?4 AND machine.schema=1",
            params![
                owner.to_string(),
                Uuid::nil().to_string(),
                self.installation.to_string(),
                i64::try_from(revision)?
            ],
            |row| {
                let dashboard = row
                    .get::<_, Option<String>>(2)?
                    .map(|id| row.get::<_, String>(3).map(|name| (id, name)))
                    .transpose()?;
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, dashboard))
            },
        )?;
        let dashboard = dashboard
            .map(|(id, hostname)| {
                let binding = id.parse()?;
                ensure!(
                    valid_assignment(owner, binding, &hostname, true),
                    "invalid_dashboard"
                );
                Ok::<_, anyhow::Error>(Name { binding, hostname })
            })
            .transpose()?;
        Ok((runs.try_into()?, names.try_into()?, dashboard))
    }

    pub fn prepare(&self, policy: &Machine, owner: &Account, plan: &Plan) -> Result<Allocation> {
        self.prepare_with_suffix(policy, owner, plan, suffix)
    }

    fn prepare_with_suffix(
        &self,
        policy: &Machine,
        owner: &Account,
        plan: &Plan,
        mut next_suffix: impl FnMut(Uuid, Uuid, usize) -> String,
    ) -> Result<Allocation> {
        let _maintenance = self.maintenance_guard(owner.id)?;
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
                let name = reserve(tx, owner, plan.workspace, service, label, &mut next_suffix)?;
                #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
                if let Some(policy) = policy.tailnet.as_ref().filter(|p| p.apps.contains(&owner.id)
                    && p.names == crate::machine::policy::Naming::Services)
                    && policy.services.get(&name.tailnet(owner.id, policy)?.hostname).is_some_and(|s| s.owner == owner.id)
                {
                    tx.execute("INSERT OR IGNORE INTO service_assignments VALUES (?1)",[name.binding.to_string()])?;
                }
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
                "SELECT allocation FROM runs WHERE account=?1 AND run=?2 AND plan IS NOT NULL AND closing=0",
                params![account.to_string(), run.to_string()],
                |r| r.get(0),
            )
            .optional()?
            .context("run_not_reserved")?;
        Ok(serde_json::from_str(&encoded)?)
    }

    pub fn close(&self, account: Uuid, run: Uuid) -> Result<()> {
        self.change(|tx| {
            tx.execute(
                "UPDATE runs SET closing=1 WHERE account=?1 AND run=?2 AND plan IS NOT NULL",
                params![account.to_string(), run.to_string()],
            )?;
            Ok(())
        })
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
}

mod retirement;
pub use retirement::Retirement;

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
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    if let Some(tailnet) = &policy.tailnet {
        let mut assign = tx.prepare(
            "INSERT OR IGNORE INTO service_assignments
             SELECT binding FROM names WHERE account=?1 AND service!=''
             AND substr(hostname,-20,10)=?2 AND retired=0",
        )?;
        for (host, service) in &tailnet.services {
            let tag = host
                .split_once('.')
                .and_then(|(label, _)| label.strip_prefix("app-"))
                .context("invalid_service_definition")?;
            assign.execute(params![service.owner.to_string(), tag])?;
        }
    }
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
    // The only installation-owned origin. It has no account row, and
    // neither an endorsement nor a project reservation can select it.
    if name == crate::ingress::shortcut::HOST {
        return Ok(binding == policy.id);
    }
    let path = database();
    // A short name inherits its authority from the full one. The edge can't
    // choose it, because the account endorsed the address that contains it.
    let full = shortened(
        &connect(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
        name,
        binding,
    )?;
    let name = full.as_deref().unwrap_or(name);
    let Some(owner) = assignment(&path, policy, name, binding)? else {
        return Ok(false);
    };
    owner.home()?;
    // This authority is outside the edge's write boundary. In particular a
    // fabricated row cannot grant a .local, external or arbitrary app name.
    endorsement::matches(owner, policy.issuer_uid, name, binding)
}

fn assignment<'a>(
    path: &Path,
    policy: &'a Machine,
    name: &str,
    binding: Uuid,
) -> Result<Option<&'a Account>> {
    // LAN uses the same permanent reservation and a different account
    // endorsement. The edge cannot authorize its dashboard or a made-up
    // name by writing a new .local record into its own database.
    let lan = name
        .strip_suffix(".local")
        .map(|stem| format!("{stem}.localhost"));
    let name = lan.as_deref().unwrap_or(name);
    let conn = connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    check_installation(&conn, policy.id)?;
    let record:Option<(String,String,String,i64)>=conn.query_row(
        "SELECT account,workspace,service,revision FROM names CROSS JOIN machine WHERE hostname=?1 AND binding=?2 AND retired=0",
        params![name,binding.to_string()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))
    ).optional()?;
    let Some((account, workspace, service, revision)) = record else {
        return Ok(None);
    };
    let Some(owner) = policy
        .accounts
        .iter()
        .find(|a| a.enabled && a.id.to_string() == account)
    else {
        return Ok(None);
    };
    ensure!(
        revision == i64::try_from(policy.revision)?,
        "policy_not_applied"
    );
    let workspace = Uuid::parse_str(&workspace)?;
    if workspace.is_nil() != service.is_empty()
        || (lan.is_some() && (workspace.is_nil() || !owner.allow_lan || policy.lan.is_none()))
        || !valid_assignment(owner.id, binding, name, workspace.is_nil())
    {
        return Ok(None);
    }
    Ok(Some(owner))
}

/// `shop-abcdefghij.localhost` has the short name `shop`. The oldest live
/// reservation keeps it. Nothing is stored, so the edge and the issuer derive
/// the same answer. `parcela` always means the dashboard.
fn short_names(conn: &Connection, only: Option<Uuid>) -> Result<HashMap<String, Name>> {
    let mut query = conn.prepare(
        "SELECT account,binding,hostname FROM names WHERE retired=0 AND service!='' ORDER BY rowid",
    )?;
    let mut rows = query.query([])?;
    let mut found = HashMap::new();
    while let Some(row) = rows.next()? {
        let owner = row.get::<_, String>(0)?.parse::<Uuid>()?;
        let hostname: String = row.get(2)?;
        let Some((stem, _)) = hostname
            .strip_suffix(".localhost")
            .and_then(|label| label.rsplit_once('-'))
        else {
            continue;
        };
        if stem != "parcela" && only.is_none_or(|id| id == owner) {
            let binding = row.get::<_, String>(1)?.parse()?;
            let stem = stem.to_owned();
            found.entry(stem).or_insert(Name { binding, hostname });
        }
    }
    Ok(found)
}

fn shortened(conn: &Connection, name: &str, binding: Uuid) -> Result<Option<String>> {
    let Some(stem) = name.strip_suffix(".localhost") else {
        return Ok(None);
    };
    Ok(short_names(conn, None)?
        .remove(stem)
        .filter(|full| full.binding == binding)
        .map(|full| full.hostname))
}

pub fn valid_assignment(account: Uuid, binding: Uuid, name: &str, dashboard: bool) -> bool {
    let Some(label) = name.strip_suffix(".localhost") else {
        return false;
    };
    let Some((stem, tag)) = label.rsplit_once('-') else {
        return false;
    };
    !binding.is_nil()
        && dns_label(label).is_ok()
        && dns_label(stem).is_ok()
        && (!dashboard || stem == "parcela")
        && tag == suffix(account, binding, if dashboard { 16 } else { 10 })
}

mod endorsement;
pub use endorsement::{endorse, endorse_lan};

fn reserve(
    tx: &Transaction<'_>,
    owner: &Account,
    workspace: Uuid,
    service: &str,
    label: &str,
    mut next_suffix: impl FnMut(Uuid, Uuid, usize) -> String,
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
    // Derive a random public label from the new binding and enrollment.
    // The signer can check the exact scope independently of the edge.
    let width = if dashboard { 16 } else { 10 };
    let label = sanitize_label(label).context("invalid_label")?;
    let stem = label[..label.len().min(62 - width)].trim_end_matches('-');
    for _ in 0..8 {
        let binding = Uuid::new_v4();
        let host = format!("{stem}-{}.localhost", next_suffix(owner.id, binding, width));
        if tx.execute("INSERT OR IGNORE INTO names(binding,hostname,account,workspace,service) VALUES (?1,?2,?3,?4,?5)",
            params![binding.to_string(),host,account,workspace,service])? == 1 {
            return Ok(Name {binding,hostname:host});
        }
    }
    bail!("name_conflict")
}

fn suffix(account: Uuid, binding: Uuid, width: usize) -> String {
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let bytes = Sha256::new()
        .chain_update(account.as_bytes())
        .chain_update(binding.as_bytes())
        .finalize();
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
        if !crate::state::ports::available_for_project(port) {
            continue;
        }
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
