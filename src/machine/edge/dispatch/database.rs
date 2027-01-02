//! Only durable bindings and retired credential-ID digests cross a restart.
//! A private directory lease excludes a second edge during monitor recovery.
use super::*;
use crate::state::private::{Identity, Lock};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, params};
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
    time::Duration,
};

const FILE: &str = "dispatch.sqlite3";
const JOURNAL: &str = "dispatch.sqlite3-journal";
const COLUMNS: &str = "node,peer_id,user_id,owner,digest,phase";

#[derive(PartialEq, Eq)]
pub(super) enum Phase {
    Staged,
    Active,
    Suspended,
}

pub(super) struct Slot {
    pub monitor: Monitor,
    pub binding: Binding,
    pub phase: Phase,
}

impl Slot {
    fn read(row: &rusqlite::Row<'_>, policy: &Policy) -> Result<Self> {
        let node = row.get::<_, String>(0)?;
        let id = row.get::<_, String>(1)?;
        let user = row.get::<_, String>(2)?;
        let owner = row.get::<_, String>(3)?;
        let digest = row.get(4)?;
        let phase = match row.get::<_, String>(5)?.as_str() {
            "staged" => Phase::Staged,
            "active" => Phase::Active,
            "suspended" => Phase::Suspended,
            _ => anyhow::bail!("invalid_phase"),
        };
        let monitor = Monitor {
            id: id.parse()?,
            node,
            user: user.parse()?,
        };
        let scope = policy.scope(owner.parse()?)?;
        ensure!(
            id == monitor.id.to_string()
                && user == monitor.user.to_string()
                && owner == scope.enrollment().to_string()
                && (phase == Phase::Suspended || policy.grants.contains_key(&scope.enrollment())),
            "invalid_dispatch_identity"
        );
        let binding = Binding::new(scope, &monitor.node, monitor.user.get(), digest)?;
        Ok(Self {
            monitor,
            binding,
            phase,
        })
    }
}

fn list(conn: &Connection, p: &Policy, owner: Option<Uuid>) -> Result<Vec<Slot>> {
    let mut query = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM bindings WHERE (?1 IS NULL OR owner=?1) ORDER BY node"
    ))?;
    let mut rows = query.query([owner.map(|id| id.to_string())])?;
    let mut slots = Vec::new();
    while let Some(row) = rows.next()? {
        ensure!(slots.len() < MAX_MONITORS, "monitor_limit");
        slots.push(Slot::read(row, p)?);
    }
    Ok(slots)
}

fn get(conn: &Connection, p: &Policy, node: &str) -> Result<Option<Slot>> {
    let mut query = conn.prepare(&format!("SELECT {COLUMNS} FROM bindings WHERE node=?1"))?;
    let mut rows = query.query([node])?;
    rows.next()?.map(|row| Slot::read(row, p)).transpose()
}

fn check_dir(dir: &Path, uid: u32) -> Result<()> {
    // SAFETY: the process identity getters have no preconditions.
    let (real, effective) = unsafe { (libc::getuid(), libc::geteuid()) };
    let meta = fs::symlink_metadata(dir)?;
    ensure!(
        uid == real
            && uid == effective
            && dir.is_absolute()
            && dir.canonicalize()? == dir
            && meta.is_dir()
            && meta.uid() == uid
            && meta.mode() & 0o7777 == 0o700,
        "insecure_dispatch_directory"
    );
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let m = fs::symlink_metadata(entry.path())?;
        ensure!(
            (name == FILE || name == JOURNAL)
                && m.is_file()
                && m.uid() == uid
                && m.nlink() == 1
                && m.mode() & 0o7777 == 0o600,
            "insecure_dispatch_file"
        );
    }
    Ok(())
}

fn initialize(tx: &Transaction<'_>, p: &Policy) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE machine(
            schema INTEGER PRIMARY KEY CHECK(schema=2),
            installation TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
            edge_uid INTEGER NOT NULL, tailnet TEXT NOT NULL, device TEXT NOT NULL,
            fqdn TEXT NOT NULL, grants TEXT NOT NULL,
            dirty INTEGER NOT NULL CHECK(dirty IN (0,1))
         ) STRICT;
         CREATE TABLE credentials(
            digest BLOB PRIMARY KEY CHECK(length(digest)=32)
         ) STRICT;
         CREATE TABLE bindings(
            node TEXT PRIMARY KEY, peer_id TEXT NOT NULL UNIQUE,
            user_id TEXT NOT NULL, owner TEXT NOT NULL,
            digest BLOB NOT NULL UNIQUE REFERENCES credentials,
            phase TEXT NOT NULL CHECK(phase IN ('staged','active','suspended'))
         ) STRICT;
         CREATE INDEX by_owner ON bindings(owner);",
    )?;
    tx.execute(
        "INSERT INTO machine VALUES (2,?1,?2,?3,?4,?5,?6,?7,0)",
        params![
            p.installation.to_string(),
            p.revision,
            p.edge_uid,
            p.tailnet,
            p.device,
            p.fqdn,
            serde_json::to_string(&p.grants)?
        ],
    )?;
    Ok(())
}

fn apply_policy(tx: &Transaction<'_>, p: &Policy) -> Result<bool> {
    let (revision, grants, dirty): (i64, String, bool) = tx
        .query_row(
            "SELECT revision,grants,dirty FROM machine WHERE schema=2 AND installation=?1
         AND edge_uid=?2 AND tailnet=?3 AND device=?4 AND fqdn=?5",
            params![
                p.installation.to_string(),
                p.edge_uid,
                p.tailnet,
                p.device,
                p.fqdn
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .context("dispatch_policy_mismatch")?;
    let next = serde_json::to_string(&p.grants)?;
    ensure!(
        p.revision > revision || (p.revision == revision && grants == next),
        "stale_dispatch_policy"
    );
    if p.revision != revision {
        // All active and staged bindings were admitted under this durable
        // map. Suspend withdrawals and regrants atomically with its update,
        // including on a dirty open before monitor reconciliation.
        let old: BTreeMap<Uuid, Uuid> = serde_json::from_str(&grants)?;
        ensure!(
            serde_json::to_string(&old)? == grants,
            "invalid_dispatch_grants"
        );
        for (owner, grant) in old {
            if p.grants.get(&owner) != Some(&grant) {
                tx.execute(
                    "UPDATE bindings SET phase='suspended' WHERE owner=?1",
                    [owner.to_string()],
                )?;
            }
        }
        tx.execute(
            "UPDATE machine SET revision=?1,grants=?2",
            params![p.revision, next],
        )?;
    }
    // Disabling an enrollment keeps its ID in root's machine policy.
    // Only a subsequent explicit re-enrollment can remove that ID, after
    // the old proof is gone and the entire account store was retired.
    // This also works if the device was offline for both policy changes.
    // Keep credentials as tombstones so an old browser key can never be reused.
    let mut counts = HashMap::new();
    for slot in list(tx, p, None)? {
        let owner = slot.binding.scope().enrollment();
        let count = counts.entry(owner).or_insert(0);
        *count += 1;
        ensure!(*count <= MAX_DEVICES, "invalid_device_count");
        if !p.enrollments.contains(&owner) {
            ensure!(
                !p.grants.contains_key(&owner) && slot.phase == Phase::Suspended,
                "unconfirmed_enrollment_retirement"
            );
            remove_suspended(tx, p, &slot.binding)?;
        }
    }
    Ok(dirty)
}

pub(super) struct Database {
    conn: Connection,
    dir: PathBuf,
    uid: u32,
    file: Identity,
    lock: Lock,
}

impl Database {
    pub fn open(dir: &Path, p: &Policy, create: bool) -> Result<(Self, bool)> {
        check_dir(dir, p.edge_uid)?;
        let lock = Lock::exclusive(
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
                .open(dir)?,
        )?;
        let path = dir.join(FILE);
        if create {
            ensure!(
                fs::read_dir(dir)?.next().is_none(),
                "dispatch_already_initialized"
            );
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&path)?
                .sync_all()?;
        } else {
            ensure!(
                fs::symlink_metadata(&path)?.len() > 0,
                "empty_dispatch_store"
            );
        }
        let file = Identity::read(&path)?;
        check_dir(dir, p.edge_uid)?;
        let mut conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        conn.busy_timeout(Duration::from_millis(350))?;
        conn.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON;
            PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA temp_store=MEMORY;",
        )?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if create {
            initialize(&tx, p)?;
        }
        ensure!(
            tx.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? == "ok"
                && !tx.prepare("PRAGMA foreign_key_check")?.exists([])?
                && tx.query_row(
                    "SELECT count(*) FROM sqlite_schema WHERE sql IS NOT NULL",
                    [],
                    |r| r.get::<_, i64>(0)
                )? == 4,
            "corrupt_dispatch_store"
        );
        let interrupted = apply_policy(&tx, p)?;
        tx.execute("UPDATE machine SET dirty=1", [])?;
        tx.commit()?;
        File::open(dir)?.sync_all()?;
        let db = Self {
            conn,
            dir: dir.to_owned(),
            uid: p.edge_uid,
            file,
            lock,
        };
        db.check()?;
        Ok((db, interrupted))
    }

    pub fn check(&self) -> Result<()> {
        check_dir(&self.dir, self.uid)?;
        ensure!(
            self.lock.identity()?.matches(&self.dir) && self.file.matches(&self.dir.join(FILE)),
            "dispatch_store_replaced"
        );
        Ok(())
    }

    pub fn mark_clean(&mut self) -> Result<()> {
        ensure!(
            self.conn
                .execute("UPDATE machine SET dirty=0 WHERE dirty=1", [])?
                == 1,
            "invalid_monitor_state"
        );
        Ok(())
    }

    pub fn sync_policy(&mut self, p: &Policy) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        apply_policy(&tx, p)?;
        tx.commit()?;
        Ok(())
    }

    pub fn get(&self, p: &Policy, node: &str) -> Result<Option<Slot>> {
        get(&self.conn, p, node)
    }

    pub fn contains_id(&self, id: NonZeroU64) -> Result<bool> {
        Ok(self
            .conn
            .prepare("SELECT 1 FROM bindings WHERE peer_id=?1")?
            .exists([id.to_string()])?)
    }

    pub fn account(&self, p: &Policy, owner: Uuid) -> Result<Vec<Slot>> {
        list(&self.conn, p, Some(owner))
    }

    pub fn paired(&self, p: &Policy) -> Result<Vec<(Uuid, Monitor)>> {
        Ok(list(&self.conn, p, None)?
            .into_iter()
            .filter(|s| s.phase == Phase::Active)
            .map(|s| (s.binding.scope().enrollment(), s.monitor))
            .collect())
    }

    pub fn monitors(&self, p: &Policy) -> Result<Vec<Monitor>> {
        Ok(self.paired(p)?.into_iter().map(|(_, m)| m).collect())
    }

    pub fn reconcile(&mut self, p: &Policy, owner: Uuid, local: &[Status]) -> Result<Vec<Binding>> {
        ensure!(local.len() <= MAX_DEVICES, "device_limit");
        let scope = p.scope(owner)?;
        let mut nodes = BTreeSet::new();
        let mut digests = BTreeSet::new();
        for item in local {
            let current = &item.binding;
            ensure!(
                current.scope() == &scope
                    && identifier(current.node())
                    && current.user() != 0
                    && nodes.insert(current.node())
                    && digests.insert(current.digest()),
                "invalid_account_inventory"
            );
            if let Some(old) = &item.replacing {
                ensure!(
                    !item.active
                        && old.scope() == &scope
                        && old.node() == current.node()
                        && old.user() == current.user()
                        && digests.insert(old.digest()),
                    "invalid_replacement"
                );
            }
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let slots = list(&tx, p, Some(owner))?;
        let extra = local
            .iter()
            .any(|item| item.active && !slots.iter().any(|s| s.binding == item.binding));
        let mut closed = Vec::new();
        for slot in slots {
            let confirmed = local
                .iter()
                .any(|item| item.active && item.binding == slot.binding);
            if slot.phase == Phase::Active && !confirmed {
                tx.execute(
                    "UPDATE bindings SET phase='suspended' WHERE digest=?1",
                    [slot.binding.digest()],
                )?;
            }
            if !confirmed || slot.phase != Phase::Active {
                // Report the local record to close when the account staged
                // a replacement just before the edge closed its old slot.
                let binding = local
                    .iter()
                    .find(|item| item.replacing.as_ref() == Some(&slot.binding))
                    .map(|item| item.binding.clone())
                    .unwrap_or(slot.binding);
                closed.push(binding);
            }
        }
        tx.commit()?;
        ensure!(!extra, "unmatched_account_credentials");
        Ok(closed)
    }

    pub fn stage(
        &mut self,
        p: &Policy,
        monitor: &Monitor,
        old: Option<&Binding>,
        next: &Binding,
    ) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let owner = next.scope().enrollment().to_string();
        let reserved = get(&tx, p, next.node())?;
        match (old, &reserved) {
            (Some(old), Some(slot)) => {
                ensure!(
                    slot.phase == Phase::Suspended
                        && slot.binding == *old
                        && slot.monitor == *monitor
                        && old.scope() == next.scope(),
                    "replacement_conflict"
                );
            }
            (None, None) => {
                let available: bool = tx.query_row(
                    "SELECT count(*) < ?3 AND count(*) FILTER(WHERE owner=?1) < ?4
                        AND NOT EXISTS(SELECT 1 FROM bindings WHERE peer_id=?2)
                     FROM bindings",
                    params![
                        owner,
                        monitor.id.to_string(),
                        MAX_MONITORS as i64,
                        MAX_DEVICES as i64
                    ],
                    |r| r.get(0),
                )?;
                ensure!(available, "reservation_conflict");
            }
            _ => anyhow::bail!("reservation_conflict"),
        }
        // Preserve the retired digest when the slot changes or is released.
        ensure!(
            tx.execute(
                "INSERT INTO credentials VALUES (?1) ON CONFLICT DO NOTHING",
                [next.digest()]
            )? == 1,
            "credential_reserved"
        );
        if let Some(old) = old {
            ensure!(
                tx.execute(
                    "UPDATE bindings SET digest=?1,phase='staged'
                WHERE digest=?2 AND phase='suspended'",
                    params![next.digest(), old.digest()]
                )? == 1,
                "replacement_conflict"
            );
        } else {
            tx.execute(
                "INSERT INTO bindings VALUES (?1,?2,?3,?4,?5,'staged')",
                params![
                    monitor.node,
                    monitor.id.to_string(),
                    monitor.user.to_string(),
                    owner,
                    next.digest()
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn activate(&mut self, p: &Policy, binding: &Binding) -> Result<()> {
        change(
            &self.conn,
            p,
            binding,
            "UPDATE bindings SET phase='active'
            WHERE owner=?1 AND node=?2 AND user_id=?3 AND digest=?4 AND phase='staged'",
        )
    }

    pub fn suspend(&mut self, p: &Policy, binding: &Binding) -> Result<()> {
        change(
            &self.conn,
            p,
            binding,
            "UPDATE bindings SET phase='suspended'
            WHERE owner=?1 AND node=?2 AND user_id=?3 AND digest=?4",
        )
    }

    pub fn unbind(&mut self, p: &Policy, binding: &Binding) -> Result<()> {
        remove_suspended(&self.conn, p, binding)
    }
}

fn change(conn: &Connection, p: &Policy, binding: &Binding, sql: &str) -> Result<()> {
    let owner = binding.scope().enrollment();
    ensure!(binding.scope() == &p.scope(owner)?, "wrong_scope");
    // A single guarded statement is the compare-and-swap transaction.
    ensure!(
        conn.execute(
            sql,
            params![
                owner.to_string(),
                binding.node(),
                binding.user().to_string(),
                binding.digest()
            ]
        )? == 1,
        "binding_conflict"
    );
    Ok(())
}

fn remove_suspended(conn: &Connection, p: &Policy, binding: &Binding) -> Result<()> {
    change(
        conn,
        p,
        binding,
        "DELETE FROM bindings
        WHERE owner=?1 AND node=?2 AND user_id=?3 AND digest=?4 AND phase='suspended'",
    )
}
