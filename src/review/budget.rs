//! One review-service slot per installation, including preparation and teardown.
//! A process exit releases SQLite locks, never the slot. No polling or launch queue.
#[cfg(test)]
mod tests;

use crate::{
    ingress::elapsed,
    process::{self, Identity},
    review::installation::TokenIssue,
    state::private,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const DATABASE: &str = "review.sqlite3";
const CONFIRM: Duration = Duration::from_secs(60);
const GUEST: Duration = Duration::from_secs(300);
const RETENTION: i64 = 7 * 24 * 60 * 60;
const IO_TIMEOUT: Duration = Duration::from_millis(250);

/// Supplied by the trusted reviewer at confirmation. The run is also the
/// one-use operation ID. No URL, Git ref, free-form reason or secret is stored.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approved {
    /// Taken before final reviewer checks, never reset at reservation.
    pub confirm_by: Duration,
    pub run: Uuid,
    pub account: Uuid,
    pub repository: u64,
    pub pull: u64,
    pub actor: u64,
    pub head: String,
    pub base: String,
    /// SHA-256 of the trusted boot manifest.
    pub image: String,
}

impl Approved {
    fn validate(&self) -> Result<()> {
        let digest = |s: &str, len| {
            s.len() == len
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                && !s.bytes().all(|b| b == b'0')
        };
        ensure!(
            !self.run.is_nil()
                && !self.account.is_nil()
                && self.repository > 0
                && self.pull > 0
                && self.actor > 0
                && digest(&self.head, 40)
                && digest(&self.base, 40)
                && digest(&self.image, 64),
            "invalid review decision"
        );
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Phase {
    Reserved,
    Starting,
    Launched {
        launcher: Identity,
    },
    Running {
        launcher: Identity,
        emulator: Identity,
    },
    Drained {
        launcher: Identity,
        emulator: Identity,
    },
}

/// Private to the trusted controller. Never expose another account's record.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    pub approved: Approved,
    pub phase: Phase,
    controller: Identity,
    guest_until: Option<Duration>,
}

impl Pending {
    fn processes(&self) -> impl Iterator<Item = &Identity> {
        let (launcher, emulator) = match &self.phase {
            Phase::Reserved | Phase::Starting => (None, None),
            Phase::Launched { launcher } => (Some(launcher), None),
            Phase::Running { launcher, emulator } | Phase::Drained { launcher, emulator } => {
                (Some(launcher), Some(emulator))
            }
        };
        launcher.into_iter().chain(emulator)
    }

    fn validate(&self) -> Result<()> {
        self.approved.validate()?;
        let boot = self.controller.validated_boot()?;
        let mut seen = std::collections::BTreeSet::from([self.controller.pid]);
        for process in self.processes() {
            ensure!(
                process.validated_boot()? == boot && seen.insert(process.pid),
                "inconsistent review process identities"
            );
        }
        ensure!(
            self.approved.confirm_by >= CONFIRM
                && match self.guest_until {
                    None => matches!(self.phase, Phase::Reserved),
                    Some(end) =>
                        !matches!(self.phase, Phase::Reserved)
                            && end
                                .checked_sub(GUEST)
                                .is_some_and(|start| (self.approved.confirm_by - CONFIRM
                                    ..self.approved.confirm_by)
                                    .contains(&start)),
                },
            "invalid review record"
        );
        Ok(())
    }

    fn check_gone(&self) -> Result<()> {
        for process in self.processes() {
            ensure!(
                Identity::read(process.pid)?.as_ref() != Some(process),
                "review guest cleanup pending"
            );
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct Budget {
    path: PathBuf,
    identity: private::Identity,
    expected: Option<Uuid>,
}

#[must_use = "dropping an unresolved reservation keeps the installation busy"]
pub struct Reservation {
    budget: Budget,
    record: Pending,
}

fn wall_time() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?)
}

fn connect(path: &Path, timeout: Duration) -> Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(timeout)?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA synchronous=EXTRA; PRAGMA secure_delete=ON;",
    )?;
    Ok(db)
}

fn prune(db: &Connection, now: i64) -> Result<()> {
    db.execute("DELETE FROM runs WHERE finished <= ?1", [now - RETENTION])?;
    Ok(())
}

impl Budget {
    /// Isolated callers without an installation pin.
    pub fn provision(root: &Path) -> Result<()> {
        Self::provision_pinned(root).map(drop)
    }

    /// Publish a complete database exactly once. Save the returned identity
    /// separately in installation policy, never infer it at service startup.
    pub fn provision_pinned(root: &Path) -> Result<Uuid> {
        private::existing_directory(root)?;
        let tmp = tempfile::NamedTempFile::new_in(root)?;
        let db = connect(tmp.path(), Duration::ZERO)?;
        let id = Uuid::new_v4();
        db.execute_batch(
            "CREATE TABLE budget_identity(
                singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
                id TEXT NOT NULL
            ) STRICT;
            CREATE TABLE runs(
                run TEXT PRIMARY KEY,
                audit TEXT NOT NULL,
                finished INTEGER,
                outcome TEXT CHECK(outcome IN (
                    'cancelled','stopped','reconciled',
                    'token_issuance_unconfirmed','token_revocation_unconfirmed'
                )),
                CHECK((finished IS NULL) = (outcome IS NULL))
            ) STRICT;
            CREATE UNIQUE INDEX one_slot ON runs((1)) WHERE finished IS NULL;
            PRAGMA user_version=3;",
        )?;
        db.execute(
            "INSERT INTO budget_identity VALUES(1, ?1)",
            [id.to_string()],
        )?;
        drop(db);
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(root.join(DATABASE))?;
        File::open(root)?.sync_all()?;
        Ok(id)
    }

    /// Isolated callers without an installation pin.
    pub fn open(root: &Path) -> Result<Self> {
        let budget = Self::open_with_identity(root, None)?;
        budget.prune()?;
        Ok(budget)
    }

    /// Require the identity returned at provisioning, including on reopen
    /// after the original file identity is no longer available.
    pub fn open_pinned(root: &Path, expected: Uuid) -> Result<Self> {
        let budget = Self::validate_pinned(root, expected)?;
        budget.prune()?;
        Ok(budget)
    }

    /// The installed service must acquire exclusive ownership and recheck
    /// enrollment before it may prune records or reconcile an old run.
    pub(super) fn validate_pinned(root: &Path, expected: Uuid) -> Result<Self> {
        ensure!(!expected.is_nil(), "invalid review database identity");
        Self::open_with_identity(root, Some(expected))
    }

    fn open_with_identity(root: &Path, expected: Option<Uuid>) -> Result<Self> {
        private::existing_directory(root)?;
        let path = root.join(DATABASE);
        let budget = Self {
            identity: private::Identity::read(&path)?,
            path,
            expected,
        };
        budget.pending()?;
        Ok(budget)
    }

    fn db(&self, timeout: Duration) -> Result<Connection> {
        private::existing_directory(self.path.parent().context("missing review root")?)?;
        let meta = fs::symlink_metadata(&self.path)?;
        // SAFETY: geteuid has no arguments.
        ensure!(
            self.identity.matches(&self.path)
                && meta.is_file()
                && meta.uid() == unsafe { libc::geteuid() }
                && meta.nlink() == 1
                && meta.mode() & 0o7777 == 0o600
                && meta.len() > 0,
            "unsafe or replaced review database"
        );
        let db = connect(&self.path, timeout)?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(version == 3, "unknown review database schema");
        let (singleton, stored): (i64, String) =
            db.query_one("SELECT singleton, id FROM budget_identity", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        let id = Uuid::parse_str(&stored)?;
        ensure!(
            singleton == 1
                && !id.is_nil()
                && stored == id.to_string()
                && self.expected.is_none_or(|expected| expected == id),
            "invalid or replaced review database identity"
        );
        Ok(db)
    }

    /// Also run from periodic service maintenance when the machine is idle.
    /// Pending rows have a NULL completion time and never age out.
    pub fn prune(&self) -> Result<()> {
        prune(&self.db(IO_TIMEOUT)?, wall_time()?)
    }

    /// Invoke at the moment of consent, before copying source, allocating a
    /// preview name or starting the sandbox. A busy response consumes no slot.
    pub fn reserve(&self, approved: Approved) -> Result<Option<Reservation>> {
        approved.validate()?;
        match self.try_reserve(approved) {
            Err(e)
                if matches!(
                    e.downcast_ref::<rusqlite::Error>()
                        .and_then(|e| e.sqlite_error_code()),
                    Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
                ) =>
            {
                Ok(None)
            }
            result => result,
        }
    }

    fn try_reserve(&self, approved: Approved) -> Result<Option<Reservation>> {
        let now = elapsed()?;
        ensure!(
            now < approved.confirm_by && approved.confirm_by <= now + CONFIRM,
            "expired or invalid review consent"
        );
        let record = Pending {
            approved,
            phase: Phase::Reserved,
            controller: Identity::read(std::process::id())?.context("no review controller")?,
            guest_until: None,
        };
        record.validate()?;
        let mut db = self.db(Duration::ZERO)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Admission stays nonblocking. Only the elected writer waits for
        // overlapping reads (including a rival's schema check) at commit.
        tx.busy_timeout(IO_TIMEOUT)?;
        let busy: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE finished IS NULL)",
            [],
            |r| r.get(0),
        )?;
        if busy {
            return Ok(None);
        }
        prune(&tx, wall_time()?)?;
        tx.execute(
            "INSERT INTO runs(run,audit) VALUES (?1,?2)",
            params![
                record.approved.run.to_string(),
                serde_json::to_string(&record)?
            ],
        )
        .context("review operation already used or unavailable")?;
        tx.commit()?;
        Ok(Some(Reservation {
            budget: self.clone(),
            record,
        }))
    }

    pub fn pending(&self) -> Result<Option<Pending>> {
        let db = self.db(IO_TIMEOUT)?;
        let row: Option<(String, String)> = db
            .query_one(
                "SELECT run,audit FROM runs WHERE finished IS NULL",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((run, audit)) = row else {
            return Ok(None);
        };
        let record: Pending =
            serde_json::from_str(&audit).map_err(|_| anyhow::anyhow!("invalid pending review"))?;
        record.validate()?;
        ensure!(
            run == record.approved.run.to_string() && audit == serde_json::to_string(&record)?,
            "changed review record"
        );
        Ok(Some(record))
    }

    fn pending_run(&self, run: Uuid) -> Result<Pending> {
        let record = self.pending()?.context("no pending review")?;
        ensure!(record.approved.run == run, "review run changed");
        Ok(record)
    }

    /// Service restart can release only a verified prior boot. Complete
    /// against the same audit we checked, even if the slot changes meanwhile.
    pub fn reconcile_after_reboot(&self, run: Uuid) -> Result<()> {
        let record = self.pending_run(run)?;
        ensure!(
            record.controller.previous_boot(record.processes())?,
            "review recovery requires reboot evidence"
        );
        self.complete(&record, "reconciled")
    }

    /// The recovery controller must first close the exact preview and drain
    /// its streams. Only volatile guest scratch is supported. Never signal
    /// a PID from this record or reopen an interrupted preview.
    pub fn reconcile(&self, run: Uuid) -> Result<()> {
        let record = self.pending_run(run)?;
        if !record.controller.previous_boot(record.processes())? {
            ensure!(
                Identity::read(record.controller.pid)?.as_ref() != Some(&record.controller),
                "review controller still alive"
            );
            ensure!(
                !matches!(record.phase, Phase::Starting | Phase::Launched { .. }),
                "unverified guest creation requires reboot evidence"
            );
            record.check_gone()?;
        }
        self.complete(&record, "reconciled")
    }

    fn complete(&self, record: &Pending, outcome: &str) -> Result<()> {
        let mut db = self.db(IO_TIMEOUT)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = wall_time()?;
        let changed = tx.execute(
            "UPDATE runs SET finished=?3, outcome=?4 WHERE run=?1 AND audit=?2 AND finished IS NULL",
            params![record.approved.run.to_string(), serde_json::to_string(record)?, now, outcome]
        )?;
        ensure!(changed == 1, "review run changed");
        prune(&tx, now)?;
        tx.commit()?;
        Ok(())
    }
}

impl Reservation {
    /// A cloned approval could exist in another installation. Capture both
    /// identities before giving a worker mutable access to the reservation.
    pub(super) fn binding(&self) -> (private::Identity, Uuid) {
        (self.budget.identity.clone(), self.record.approved.run)
    }

    /// A cancelled reservation still exists in memory. Only the exact
    /// outstanding record owned by this process may stage guest inputs.
    fn current(&self) -> Result<()> {
        let pending = self.budget.pending()?.context("review reservation lost")?;
        ensure!(
            serde_json::to_string(&pending)? == serde_json::to_string(&self.record)?
                && Identity::read(std::process::id())?.as_ref() == Some(&self.record.controller),
            "review reservation changed"
        );
        Ok(())
    }

    pub(super) fn reserved(&self) -> Result<&Approved> {
        self.current()?;
        ensure!(
            matches!(self.record.phase, Phase::Reserved)
                && elapsed()? < self.record.approved.confirm_by,
            "review reservation changed"
        );
        Ok(&self.record.approved)
    }

    /// Require the same durable reservation on both sides of a broker handoff.
    pub(super) fn started(&self, run: Uuid) -> Result<()> {
        self.current()?;
        ensure!(
            self.record.approved.run == run
                && matches!(self.record.phase, Phase::Starting)
                && elapsed()? < self.record.approved.confirm_by
                && elapsed()? < self.record.guest_until.context("missing guest deadline")?,
            "review start changed"
        );
        Ok(())
    }

    fn save(&mut self, phase: Phase, end: Option<Duration>) -> Result<()> {
        let mut next = self.record.clone();
        next.phase = phase;
        next.guest_until = end;
        next.validate()?;
        let db = self.budget.db(IO_TIMEOUT)?;
        let changed = db.execute(
            "UPDATE runs SET audit=?3 WHERE run=?1 AND audit=?2 AND finished IS NULL",
            params![
                self.record.approved.run.to_string(),
                serde_json::to_string(&self.record)?,
                serde_json::to_string(&next)?
            ],
        )?;
        ensure!(changed == 1, "review run changed");
        self.record = next;
        Ok(())
    }

    /// A failed preflight may be cancelled after discarding any staged inputs.
    /// Crossing the spawn boundary always requires verification or recovery.
    pub fn cancel(&self) -> Result<()> {
        ensure!(
            matches!(self.record.phase, Phase::Reserved),
            "review launch already attempted"
        );
        self.budget.complete(&self.record, "cancelled")
    }

    /// A failed setup can free only an unstarted reservation, after
    /// discarding all staged resources. Never replace the original error
    /// with an invalid cancellation attempt after the durable transition.
    pub fn failed_start(&self, cause: anyhow::Error) -> anyhow::Error {
        if !matches!(self.record.phase, Phase::Reserved) {
            return cause.context("review start recorded, slot retained for explicit recovery");
        }
        // Only the contents token is requested under a reservation. A failed
        // preflight frees the slot, but a token may still be outstanding.
        let outcome = match cause.downcast_ref::<TokenIssue>() {
            Some(TokenIssue::Issuance) => "token_issuance_unconfirmed",
            Some(TokenIssue::Revocation) => "token_revocation_unconfirmed",
            None => "cancelled",
        };
        match self.budget.complete(&self.record, outcome) {
            Ok(()) => cause,
            Err(error) => cause.context(format!(
                "review cancellation failed, recovery required: {error}"
            )),
        }
    }

    /// Persist the possible-spawn boundary before attempting to start bwrap.
    pub fn starting(&mut self) -> Result<()> {
        ensure!(
            matches!(self.record.phase, Phase::Reserved),
            "review already started"
        );
        let now = elapsed()?;
        ensure!(
            now < self.record.approved.confirm_by,
            "review confirmation expired"
        );
        self.save(Phase::Starting, Some(now + GUEST))?;
        ensure!(
            elapsed()? < self.record.approved.confirm_by,
            "review confirmation expired"
        );
        Ok(())
    }

    /// Record the sandbox child as soon as spawn returns.
    pub fn launched(&mut self, launcher: &Identity) -> Result<()> {
        ensure!(
            matches!(self.record.phase, Phase::Starting)
                && launcher.pid != self.record.controller.pid
                && process::tree(std::slice::from_ref(&self.record.controller))?.contains(launcher),
            "unverified review launcher"
        );
        self.save(
            Phase::Launched {
                launcher: launcher.clone(),
            },
            self.record.guest_until,
        )
    }

    /// The launcher has separately verified executable, namespaces and
    /// channel binding. Recheck that its emulator is still a live descendant.
    pub fn running(&mut self, emulator: &Identity) -> Result<()> {
        let Phase::Launched { launcher } = &self.record.phase else {
            anyhow::bail!("missing review launcher")
        };
        ensure!(
            launcher.pid != emulator.pid
                && process::tree(std::slice::from_ref(launcher))?.contains(emulator),
            "unverified review emulator"
        );
        self.save(
            Phase::Running {
                launcher: launcher.clone(),
                emulator: emulator.clone(),
            },
            self.record.guest_until,
        )?;
        ensure!(
            elapsed()? < self.record.guest_until.context("missing guest deadline")?,
            "review guest expired"
        );
        Ok(())
    }

    /// Call only after successful withdrawal and stream drain, before teardown.
    pub fn drained(&mut self) -> Result<()> {
        let Phase::Running { launcher, emulator } = &self.record.phase else {
            anyhow::bail!("review is not running")
        };
        self.save(
            Phase::Drained {
                launcher: launcher.clone(),
                emulator: emulator.clone(),
            },
            self.record.guest_until,
        )
    }

    /// Only after dropping all per-guest resources and reaping the sandbox.
    pub fn finish(&self) -> Result<()> {
        ensure!(
            matches!(self.record.phase, Phase::Drained { .. }),
            "review drain pending"
        );
        self.record.check_gone()?;
        self.budget.complete(&self.record, "stopped")
    }
}
