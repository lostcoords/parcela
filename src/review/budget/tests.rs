use super::*;
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    process::{Child, Command, Stdio},
    sync::Barrier,
    thread,
    time::Instant,
};
use tempfile::TempDir;

fn approved() -> Approved {
    Approved {
        confirm_by: elapsed().unwrap() + CONFIRM,
        run: Uuid::new_v4(),
        account: Uuid::new_v4(),
        repository: 10,
        pull: 42,
        actor: 4,
        head: "1".repeat(40),
        base: "2".repeat(40),
        image: "a".repeat(64),
    }
}

fn private_root() -> Result<TempDir> {
    let root = tempfile::tempdir()?;
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
    Ok(root)
}

fn setup() -> Result<(TempDir, Budget)> {
    let root = private_root()?;
    Budget::provision(root.path())?;
    let budget = Budget::open(root.path())?;
    Ok((root, budget))
}

#[test]
fn one_installation_no_queue_or_implicit_release() -> Result<()> {
    let (root, budget) = setup()?;
    let barrier = Barrier::new(2);
    let racers = [Budget::open(root.path())?, Budget::open(root.path())?];
    for round in 0..32 {
        let [a, b] = thread::scope(|s| {
            let handles = racers.each_ref().map(|b| {
                s.spawn(|| {
                    let decision = approved();
                    barrier.wait();
                    b.reserve(decision)
                })
            });
            handles.map(|h| h.join().unwrap())
        });
        let (a, b) = (a?, b?);
        assert_ne!(a.is_some(), b.is_some(), "round {round}");
        let winner = a.or(b).unwrap();
        assert_eq!(
            budget.pending()?.unwrap().approved.run,
            winner.record.approved.run
        );
        if round < 31 {
            winner.cancel()?;
        }
    }
    let run = budget.pending()?.unwrap().approved.run;
    assert!(Budget::open(root.path())?.reserve(approved())?.is_none());
    assert!(budget.reconcile(run).is_err(), "controller still alive");
    assert!(budget.reconcile(Uuid::new_v4()).is_err());
    assert_eq!(budget.pending()?.unwrap().approved.run, run);
    Ok(())
}

#[test]
fn winning_writer_can_commit_after_a_short_overlapping_read() -> Result<()> {
    let (dir, budget) = setup()?;
    let mut db = budget.db(Duration::ZERO)?;
    let reader = db.transaction()?;
    // A contender may hold a SHARED lock while reading the schema version.
    reader.query_row("PRAGMA user_version", [], |_| Ok(()))?;
    let journal = dir.path().join(format!("{DATABASE}-journal"));
    thread::scope(|scope| -> Result<()> {
        let writer = scope.spawn(|| budget.reserve(approved()));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !writer.is_finished() && !journal.try_exists()? {
            ensure!(Instant::now() < deadline, "writer never began");
            thread::yield_now();
        }
        // Hold the reader across the writer's attempt to upgrade its lock.
        thread::sleep(Duration::from_millis(10));
        reader.commit()?;
        let winner = writer
            .join()
            .unwrap()?
            .context("winning writer lost to a reader")?;
        assert_eq!(
            budget.pending()?.unwrap().approved.run,
            winner.record.approved.run
        );
        Ok(())
    })
}

#[test]
fn writer_contention_is_busy_without_waiting_for_commit() -> Result<()> {
    let (_dir, budget) = setup()?;
    let mut db = budget.db(Duration::ZERO)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Exclusive)?;
    assert!(budget.reserve(approved())?.is_none());
    tx.commit()?;
    assert!(budget.pending()?.is_none());
    Ok(())
}

/// A disposable launcher and a child attached to its stdin pipe. Exercise
/// process identity and exit handling without a VM, network or host state.
struct Sandbox {
    child: Child,
    emulator: Identity,
}

impl Sandbox {
    fn launch(root: &Path, slot: &mut Reservation) -> Result<Self> {
        let child = Command::new("/bin/sh")
            .env_clear()
            .current_dir(root)
            .args(["-c", "/bin/cat >/dev/null; exit $?"])
            .stdin(Stdio::piped())
            .spawn()?;
        let launcher = Identity::read(child.id())?.context("missing test launcher")?;
        slot.launched(&launcher)?;
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let tree = process::tree(std::slice::from_ref(&launcher))?;
            if let Some(emulator) = tree.into_iter().find(|p| p.pid != launcher.pid) {
                return Ok(Self { child, emulator });
            }
            ensure!(Instant::now() < deadline, "no test child");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn stop(&mut self) -> Result<()> {
        ensure!(self.child.wait()?.success(), "test launcher failed");
        Ok(())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[test]
fn worker_handoff_cannot_substitute_another_installation_or_run() -> Result<()> {
    let (_first, first) = setup()?;
    let (_second, second) = setup()?;
    let request = approved();
    let slot = first.reserve(request.clone())?.unwrap();
    let duplicate = second.reserve(request)?.unwrap();
    assert_ne!(slot.binding(), duplicate.binding());
    slot.cancel()?;
    let successor = first.reserve(approved())?.unwrap();
    assert_ne!(slot.binding(), successor.binding());
    Ok(())
}

#[test]
fn requires_bound_processes_drain_and_verified_exit() -> Result<()> {
    let (dir, budget) = setup()?;
    let request = approved();
    let mut slot = budget.reserve(request.clone())?.unwrap();
    assert!(slot.drained().is_err());
    assert!(slot.finish().is_err());
    assert!(slot.started(request.run).is_err());
    slot.starting()?;
    assert!(slot.started(Uuid::new_v4()).is_err());
    slot.started(request.run)?;
    assert!(slot.cancel().is_err());
    assert!(slot.starting().is_err());
    let mut sandbox = Sandbox::launch(dir.path(), &mut slot)?;
    assert!(slot.started(request.run).is_err());
    let unrelated = Identity::read(std::process::id())?.unwrap();
    assert!(slot.running(&unrelated).is_err());
    slot.running(&sandbox.emulator)?;
    assert!(slot.finish().is_err(), "no drain");
    assert!(budget.reserve(approved())?.is_none());
    slot.drained()?;
    assert!(slot.finish().is_err(), "launcher and child alive");
    assert!(budget.reserve(approved())?.is_none());
    sandbox.stop()?;
    slot.finish()?;
    assert!(budget.pending()?.is_none());
    assert!(budget.reserve(request).is_err(), "replayed run");
    assert!(budget.reserve(approved())?.is_some());
    assert!(slot.finish().is_err(), "stale completion");
    assert!(budget.pending()?.is_some());
    Ok(())
}

#[test]
fn validates_audit_and_consent_deadline() -> Result<()> {
    let (_dir, budget) = setup()?;
    for bad in [
        Approved {
            head: "https://example.org/?token=hidden".into(),
            ..approved()
        },
        Approved {
            image: "branch-name".into(),
            ..approved()
        },
        Approved {
            repository: 0,
            ..approved()
        },
        Approved {
            actor: 0,
            ..approved()
        },
        Approved {
            account: Uuid::nil(),
            ..approved()
        },
        Approved {
            run: Uuid::nil(),
            ..approved()
        },
        Approved {
            pull: 0,
            ..approved()
        },
        Approved {
            base: "0".repeat(40),
            ..approved()
        },
    ] {
        assert!(budget.reserve(bad).is_err());
    }
    let mut slot = budget.reserve(approved())?.unwrap();
    slot.record.approved.confirm_by = elapsed()?;
    assert!(slot.starting().unwrap_err().to_string().contains("expired"));
    assert!(matches!(budget.pending()?.unwrap().phase, Phase::Reserved));
    Ok(())
}

#[test]
fn old_budgets_are_refused_without_migration() -> Result<()> {
    let (dir, budget) = setup()?;
    let db = budget.db(Duration::ZERO)?;
    for version in [1, 2] {
        db.pragma_update(None, "user_version", version)?;
        assert!(Budget::open(dir.path()).is_err());
        assert!(budget.reserve(approved()).is_err());
    }
    Ok(())
}

#[test]
fn pinned_reopen_rejects_another_valid_budget_before_pruning() -> Result<()> {
    let root = private_root()?;
    let other = private_root()?;
    let id = Budget::provision_pinned(root.path())?;
    let other_id = Budget::provision_pinned(other.path())?;
    assert!(!id.is_nil() && id != other_id);
    let original = Budget::open_pinned(root.path(), id)?;
    let run = original.reserve(approved())?.unwrap().record.approved.run;
    assert!(Budget::provision_pinned(root.path()).is_err());
    let replacement = Budget::open_pinned(other.path(), other_id)?;
    replacement.reserve(approved())?.unwrap().cancel()?;
    replacement
        .db(IO_TIMEOUT)?
        .execute("UPDATE runs SET finished = ?1", [wall_time()? - RETENTION])?;
    let file = root.path().join(DATABASE);
    let saved = root.path().join("saved");
    fs::rename(&file, &saved)?;
    fs::rename(other.path().join(DATABASE), &file)?;
    let before = fs::read(&file)?;
    assert!(Budget::open_pinned(root.path(), id).is_err());
    assert!(Budget::open_pinned(root.path(), Uuid::nil()).is_err());
    assert!(fs::read(&file)? == before, "replacement was modified");
    fs::rename(&file, other.path().join(DATABASE))?;
    fs::rename(saved, &file)?;
    let reopened = Budget::open_pinned(root.path(), id)?;
    assert_eq!(reopened.pending()?.unwrap().approved.run, run);
    Ok(())
}

#[test]
fn each_connection_rechecks_the_pin_even_on_the_original_inode() -> Result<()> {
    let root = private_root()?;
    let id = Budget::provision_pinned(root.path())?;
    let budget = Budget::open_pinned(root.path(), id)?;
    let mut slot = budget.reserve(approved())?.unwrap();
    let db = budget.db(IO_TIMEOUT)?;
    db.execute(
        "UPDATE budget_identity SET id=?1",
        [Uuid::new_v4().to_string()],
    )?;
    let before = fs::read(&budget.path)?;
    assert!(budget.pending().is_err());
    assert!(budget.prune().is_err());
    assert!(budget.reserve(approved()).is_err());
    assert!(slot.starting().is_err());
    assert!(slot.cancel().is_err());
    assert!(fs::read(&budget.path)? == before);
    db.execute("UPDATE budget_identity SET id=?1", [id.to_string()])?;
    slot.cancel()?;
    Ok(())
}

#[test]
fn only_one_canonical_non_nil_budget_identity_is_accepted() -> Result<()> {
    let root = private_root()?;
    let id = Budget::provision_pinned(root.path())?;
    let budget = Budget::open_pinned(root.path(), id)?;
    let db = budget.db(IO_TIMEOUT)?;
    let refused = || {
        assert!(Budget::open_pinned(root.path(), id).is_err());
        assert!(Budget::open(root.path()).is_err());
        assert!(budget.pending().is_err());
    };
    for invalid in [
        Uuid::nil().to_string(),
        id.simple().to_string(),
        "invalid".into(),
    ] {
        db.execute("UPDATE budget_identity SET id=?1", [invalid])?;
        refused();
    }
    db.execute("UPDATE budget_identity SET id=?1", [id.to_string()])?;
    db.execute_batch(
        "PRAGMA ignore_check_constraints=ON;
         INSERT INTO budget_identity SELECT 2, id FROM budget_identity;",
    )?;
    refused();
    db.execute("DELETE FROM budget_identity WHERE singleton=1", [])?;
    refused();
    db.execute("DELETE FROM budget_identity", [])?;
    refused();
    db.execute("DROP TABLE budget_identity", [])?;
    refused();
    Ok(())
}

#[test]
fn state_cannot_be_reinitialized_or_redirected() -> Result<()> {
    let (dir, budget) = setup()?;
    let mut slot = budget.reserve(approved())?.unwrap();
    assert!(Budget::provision(dir.path()).is_err());
    let file = dir.path().join(DATABASE);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
    assert!(Budget::open(dir.path()).is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    let other = dir.path().join("other");
    fs::hard_link(&file, &other)?;
    assert!(Budget::open(dir.path()).is_err());
    fs::remove_file(&file)?;
    assert!(Budget::open(dir.path()).is_err());
    symlink(&other, &file)?;
    assert!(Budget::open(dir.path()).is_err());
    fs::remove_file(&file)?;
    Budget::provision(dir.path())?;
    assert!(slot.starting().is_err());
    assert!(budget.reserve(approved()).is_err());
    Ok(())
}

// Spawn only this test in a child harness. Exit without unwinding at each
// cut, including with dirty uncommitted SQLite pages on disk.
const CUT: &str = "PARCELA_BUDGET_CUT";
const EXIT: i32 = 68;

fn interrupted_child(stage: &str) -> Result<()> {
    let root = std::env::current_dir()?;
    let budget = Budget::open(&root)?;
    let mut slot = budget.reserve(approved())?.unwrap();
    let cut = |here| {
        if stage == here {
            std::process::exit(EXIT)
        }
    };
    cut("reserved");
    slot.starting()?;
    cut("starting");
    let mut sandbox = Sandbox::launch(&root, &mut slot)?;
    cut("launched");
    slot.running(&sandbox.emulator)?;
    cut("running");
    slot.drained()?;
    cut("drained");
    sandbox.stop()?;
    cut("destroyed");
    if stage == "deleting" {
        let db = budget.db(Duration::ZERO)?;
        db.execute_batch("BEGIN IMMEDIATE; UPDATE runs SET finished=42, outcome='stopped'")?;
        db.cache_flush()?;
        std::process::exit(EXIT);
    }
    slot.finish()?;
    cut("finished");
    anyhow::bail!("unknown interruption")
}

fn interrupt(dir: &Path, stage: &str) -> Result<()> {
    let status = Command::new(std::env::current_exe()?)
        .env_clear()
        .env(CUT, stage)
        .current_dir(dir)
        .args(["--exact", "review::budget::tests::interruption"])
        .stdout(Stdio::null())
        .status()?;
    ensure!(status.code() == Some(EXIT), "child failed at {stage}");
    Ok(())
}

// Simulated boot evidence only. No real machine reboot.
fn simulate_reboot(budget: &Budget, record: &Pending) -> Result<()> {
    let json =
        serde_json::to_string(record)?.replace(&process::boot_id()?, &Uuid::new_v4().to_string());
    budget
        .db(IO_TIMEOUT)?
        .execute("UPDATE runs SET audit=?1 WHERE finished IS NULL", [json])?;
    Ok(())
}

#[test]
fn reboot_recovery_requires_the_exact_pending_run_and_boot_evidence() -> Result<()> {
    let root = private_root()?;
    let id = Budget::provision_pinned(root.path())?;
    interrupt(root.path(), "destroyed")?;
    let budget = Budget::open_pinned(root.path(), id)?;
    let record = budget.pending()?.unwrap();
    let run = record.approved.run;
    assert!(budget.reconcile_after_reboot(run).is_err());
    simulate_reboot(&budget, &record)?;
    let previous = budget.pending()?.unwrap();
    assert!(budget.reconcile_after_reboot(Uuid::new_v4()).is_err());
    assert!(budget.reconcile_after_reboot(Uuid::nil()).is_err());
    assert!(budget.reserve(approved())?.is_none());
    // Even the right UUID cannot complete a changed audit.
    assert!(budget.complete(&record, "reconciled").is_err());
    budget.reconcile_after_reboot(run)?;
    assert!(budget.reconcile_after_reboot(run).is_err());
    let (audit, outcome): (String, String) = budget.db(IO_TIMEOUT)?.query_one(
        "SELECT audit, outcome FROM runs WHERE finished IS NOT NULL",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(audit, serde_json::to_string(&previous)?);
    assert_eq!(outcome, "reconciled");
    assert!(budget.reserve(approved())?.is_some());
    assert!(budget.reconcile_after_reboot(run).is_err());
    Ok(())
}

#[test]
fn interruption() -> Result<()> {
    if let Ok(stage) = std::env::var(CUT) {
        return interrupted_child(&stage);
    }
    for stage in [
        "reserved",
        "starting",
        "launched",
        "running",
        "drained",
        "destroyed",
        "deleting",
        "finished",
    ] {
        let (root, _) = setup()?;
        interrupt(root.path(), stage)?;
        let budget = Budget::open(root.path())?;
        if stage == "finished" {
            assert!(budget.pending()?.is_none());
        } else {
            assert!(budget.reserve(approved())?.is_none(), "{stage}");
            let record = budget.pending()?.unwrap();
            let run = record.approved.run;
            assert!(budget.reconcile_after_reboot(run).is_err(), "{stage}");
            if matches!(stage, "starting" | "launched") {
                assert!(budget.reconcile(run).is_err(), "{stage}");
                assert!(budget.reserve(approved())?.is_none());
                simulate_reboot(&budget, &record)?;
            }
            let deadline = Instant::now() + Duration::from_secs(3);
            while record.check_gone().is_err() {
                ensure!(Instant::now() < deadline, "test processes survived {stage}");
                thread::sleep(Duration::from_millis(10));
            }
            budget.reconcile(run)?;
            assert!(budget.pending()?.is_none());
            assert!(budget.reconcile(run).is_err());
        }
        assert!(budget.reserve(approved())?.is_some());
    }
    Ok(())
}

#[test]
fn retention_never_prunes_an_unresolved_slot() -> Result<()> {
    let (dir, budget) = setup()?;
    interrupt(dir.path(), "finished")?;
    let db = budget.db(Duration::ZERO)?;
    db.execute("UPDATE runs SET finished = ?1", [wall_time()? - RETENTION])?;
    Budget::open(dir.path())?;
    let count: u32 = db.query_row("SELECT count(*) FROM runs", [], |r| r.get(0))?;
    assert_eq!(count, 0);
    let slot = budget.reserve(approved())?.unwrap();
    budget.prune()?;
    assert_eq!(
        budget.pending()?.unwrap().approved.run,
        slot.record.approved.run
    );
    Ok(())
}

#[test]
fn only_before_spawn_can_a_preflight_be_cancelled() -> Result<()> {
    let (_dir, budget) = setup()?;
    let mut slot = budget.reserve(approved())?.unwrap();
    slot.cancel()?;
    assert!(budget.pending()?.is_none());
    assert!(slot.starting().is_err(), "stale reservation");
    assert!(budget.reserve(approved())?.is_some());
    Ok(())
}

#[test]
fn corrupt_process_evidence_cannot_prove_cleanup() -> Result<()> {
    let (dir, budget) = setup()?;
    interrupt(dir.path(), "destroyed")?;
    let record = budget.pending()?.unwrap();
    let run = record.approved.run;
    let db = budget.db(Duration::ZERO)?;
    for (key, value) in [
        ("boot", serde_json::json!(Uuid::new_v4())),
        ("birth", serde_json::json!(0)),
        ("pid", serde_json::json!(record.controller.pid)),
    ] {
        let mut json = serde_json::to_value(&record)?;
        json["phase"]["drained"]["emulator"][key] = value;
        let corrupt: Pending = serde_json::from_value(json)?;
        db.execute(
            "UPDATE runs SET audit=?1",
            [serde_json::to_string(&corrupt)?],
        )?;
        assert!(budget.reconcile(run).is_err(), "{key}");
        assert!(budget.reconcile_after_reboot(run).is_err(), "{key}");
        assert!(Budget::open(dir.path()).is_err(), "{key}");
        assert!(budget.reserve(approved())?.is_none());
    }
    Ok(())
}

fn finished_outcome(budget: &Budget, slot: &Reservation) -> Result<String> {
    let (audit, outcome): (String, String) = budget.db(Duration::ZERO)?.query_row(
        "SELECT audit,outcome FROM runs WHERE run=?1 AND finished IS NOT NULL",
        [slot.record.approved.run.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(audit, serde_json::to_string(&slot.record)?);
    Ok(outcome)
}

#[test]
fn preflight_token_issues_release_the_slot_and_persist_only_the_outcome() -> Result<()> {
    let (root, budget) = setup()?;
    for (issue, expected) in [
        (TokenIssue::Issuance, "token_issuance_unconfirmed"),
        (TokenIssue::Revocation, "token_revocation_unconfirmed"),
    ] {
        let slot = budget.reserve(approved())?.unwrap();
        let cause = anyhow::Error::new(issue).context("private preflight details");
        let failure = slot.failed_start(cause);
        assert_eq!(failure.downcast_ref::<TokenIssue>(), Some(&issue));
        assert!(slot.cancel().is_err());
        let reopened = Budget::open(root.path())?;
        assert!(reopened.pending()?.is_none());
        assert_eq!(finished_outcome(&reopened, &slot)?, expected);
    }
    Ok(())
}

#[test]
fn a_token_issue_survives_a_failed_completion_without_bypassing_recovery() -> Result<()> {
    let (root, budget) = setup()?;
    let slot = budget.reserve(approved())?.unwrap();
    let mut db = budget.db(Duration::ZERO)?;
    let lock = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let issue = TokenIssue::Revocation;
    let failure = slot.failed_start(issue.into());
    assert_eq!(failure.downcast_ref::<TokenIssue>(), Some(&issue));
    assert!(failure.to_string().contains("recovery required"));
    lock.rollback()?;
    let reopened = Budget::open(root.path())?;
    let run = slot.record.approved.run;
    assert_eq!(reopened.pending()?.unwrap().approved.run, run);
    assert!(reopened.reconcile(run).is_err());
    assert!(reopened.reserve(approved())?.is_none());
    Ok(())
}

#[test]
fn startup_failure_keeps_its_cause_and_only_releases_unstarted_slots() -> Result<()> {
    let (_root, budget) = setup()?;
    let slot = budget.reserve(approved())?.unwrap();
    let failure = slot.failed_start(anyhow::anyhow!("certificate generation failed"));
    assert_eq!(failure.to_string(), "certificate generation failed");
    assert_eq!(finished_outcome(&budget, &slot)?, "cancelled");
    assert!(budget.pending()?.is_none());

    let mut slot = budget.reserve(approved())?.unwrap();
    slot.starting()?;
    let failure = slot.failed_start(anyhow::anyhow!("review boot expired or revoked"));
    assert_eq!(
        failure.root_cause().to_string(),
        "review boot expired or revoked"
    );
    assert!(
        failure
            .to_string()
            .contains("retained for explicit recovery")
    );
    assert!(matches!(budget.pending()?.unwrap().phase, Phase::Starting));
    assert!(budget.reserve(approved())?.is_none());
    Ok(())
}

#[test]
fn reserving_persists_the_remaining_consent_instead_of_starting_a_new_minute() -> Result<()> {
    let (_dir, budget) = setup()?;
    let mut decision = approved();
    decision.confirm_by = elapsed()?;
    assert!(budget.reserve(decision.clone()).is_err());
    decision.confirm_by = elapsed()? + Duration::from_secs(90);
    assert!(budget.reserve(decision.clone()).is_err());
    assert!(budget.pending()?.is_none());
    decision.confirm_by = elapsed()? + Duration::from_secs(45);
    let slot = budget.reserve(decision.clone())?.unwrap();
    assert_eq!(
        budget.pending()?.unwrap().approved.confirm_by,
        decision.confirm_by
    );
    slot.cancel()?;
    Ok(())
}
