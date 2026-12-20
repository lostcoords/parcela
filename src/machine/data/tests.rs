use super::*;
use crate::state::workspace::Role;
use rusqlite::Connection;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::Path,
};

const MANIFEST: &str = "version: 1
project: shop
services:
  web: {command: 'exit 1'}
hooks:
  setup: {command: 'do-not-print-me'}
  teardown: {command: 'never-delete-my-files'}
data:
  files: [uploads]
  sqlite: [shop.sqlite]
";

struct Fixture {
    root: tempfile::TempDir,
    inventory: Inventory,
    manifest: Manifest,
}

impl Fixture {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let base = root.path().canonicalize()?;
        let home = base.join("home");
        private::directory(&home)?;
        let state = base.join("state");
        private::directory(&state)?;
        let inventory = Inventory {
            enrollment: Uuid::new_v4(),
            home,
            state,
        };
        Ok(Self {
            root,
            inventory,
            manifest: Manifest::parse(MANIFEST)?,
        })
    }

    fn workspace(&self, name: &str) -> Result<Workspace> {
        let source = self.root.path().canonicalize()?.join(name);
        private::directory(&source)?;
        let id = Uuid::new_v4();
        private::directory(&self.inventory.runtime(id))?;
        Workspace::fixture(
            id,
            source,
            &self.manifest.project.id,
            Role::Preview,
            "signup",
            1,
        )
    }

    fn seeded(&self, workspace: &Workspace) -> Result<(Connection, PathBuf)> {
        let start = self.inventory.clone().begin(workspace, &self.manifest)?;
        let data = start.data.clone();
        private::directory(&data.join("uploads"))?;
        fs::write(data.join("uploads/file.txt"), "original")?;
        fs::write(data.join(".env"), "do-not-copy")?;
        let database = Connection::open(data.join("shop.sqlite"))?;
        database.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
            CREATE TABLE items(label TEXT); INSERT INTO items VALUES ('wal record');",
        )?;
        start.setup_completed()?;
        Ok((database, data))
    }
}

#[test]
fn teardown_requires_the_original_claim_and_an_exact_current_review() -> Result<()> {
    let f = Fixture::new()?;
    let workspace = f.workspace("checkout")?;
    let inv = &f.inventory;
    let review = || -> Result<Option<String>> {
        let plan = inv
            .inspect(&workspace, &f.manifest)?
            .teardown(&f.manifest)?
            .unwrap();
        assert_eq!(plan.command, "never-delete-my-files");
        Ok(plan.review)
    };
    assert!(review()?.is_none());
    let start = inv.clone().begin(&workspace, &f.manifest)?;
    assert!(review()?.is_none());
    start.setup_completed()?;
    let original = review()?.unwrap();
    let mut record = inv.get(start.id)?.unwrap();
    record.generation += 1;
    inv.save(&record)?;
    assert_ne!(review()?.unwrap(), original);
    record.declared.files.clear();
    inv.save(&record)?;
    assert!(review()?.is_none());
    record.declared = f.manifest.data.clone();
    inv.save(&record)?;
    fs::rename(&record.data, record.data.with_file_name("saved"))?;
    private::directory(&record.data)?;
    assert!(review().is_err());
    Ok(())
}

#[test]
fn home_data_and_runtime_stay_bound_through_setup_recovery_and_retirement() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let mut ws = f.workspace("first")?;
    let id = ws.checkout.id;
    let runtime = inv.runtime(id);
    let data = inv
        .home
        .join(format!(".local/share/parcela/workspaces/{id}/data"));
    ws.checkout.data_home = Some(inv.home.clone());
    inv.inspect(&ws, &f.manifest)?.allow_start()?;
    assert!(!inv.home.join(".local").exists());
    let start = inv.clone().begin(&ws, &f.manifest)?;
    assert!(start.setup());
    assert_eq!(start.data, data);
    assert!(!runtime.join("data").exists());
    assert_eq!(data.metadata()?.mode() & 0o777, 0o700);
    fs::write(data.join("kept"), "saved")?;
    for changed in [
        None,
        Some(inv.home.join(".")),
        Some(f.root.path().join("elsewhere")),
    ] {
        let mut other = ws.clone();
        other.checkout.data_home = changed;
        assert!(inv.clone().recover(&other, &f.manifest).is_err());
        assert!(start.authorize_setup(&other, &f.manifest).is_err());
        assert!(inv.retirement(&other).is_err());
    }
    let recovered = inv.clone().recover(&ws, &f.manifest)?;
    drop(recovered.authorize_setup(&ws, &f.manifest)?);
    recovered.setup_completed()?;
    ws.generation += 1;
    assert!(!inv.clone().begin(&ws, &f.manifest)?.setup());
    assert_eq!(
        inv.retirement(&ws)?.unwrap()["data"],
        serde_json::json!(data)
    );
    for dir in [&runtime, &data] {
        let moved = dir.with_file_name("moved");
        fs::rename(dir, &moved)?;
        private::directory(dir)?;
        assert!(inv.inspect(&ws, &f.manifest).is_err());
        fs::remove_dir(dir)?;
        fs::rename(moved, dir)?;
    }
    private::directory(&runtime.join("data"))?;
    assert!(inv.inspect(&ws, &f.manifest).is_err());
    assert_eq!(fs::read_to_string(data.join("kept"))?, "saved");
    Ok(())
}

#[test]
fn home_storage_rejects_unsafe_ancestors_and_orphans_in_either_location() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let mut ws = f.workspace("first")?;
    ws.checkout.data_home = Some(inv.home.clone());
    let outside = f.root.path().join("outside");
    private::directory(&outside)?;
    let mut path = inv.home.clone();
    for part in [
        ".local",
        "share",
        "parcela",
        "workspaces",
        &ws.checkout.id.to_string(),
        "data",
    ] {
        path.push(part);
        symlink(&outside, &path)?;
        assert!(inv.clone().begin(&ws, &f.manifest).is_err());
        assert_eq!(fs::read_dir(&outside)?.count(), 0);
        fs::remove_file(&path)?;
        private::directory(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o777))?;
        assert!(inv.clone().begin(&ws, &f.manifest).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    }
    fs::write(path.join("orphan"), "preserve")?;
    assert!(inv.clone().begin(&ws, &f.manifest).is_err());
    ws.checkout.data_home = None;
    assert!(inv.clone().begin(&ws, &f.manifest).is_err());
    let mut other = f.workspace("second")?;
    other.checkout.data_home = Some(inv.home.clone());
    private::directory(&inv.runtime(other.checkout.id).join("data"))?;
    assert!(inv.clone().begin(&other, &f.manifest).is_err());
    assert!(inv.list()?.is_empty());
    assert_eq!(fs::read_to_string(path.join("orphan"))?, "preserve");
    Ok(())
}

#[test]
fn home_snapshots_restore_only_to_the_fresh_registered_location() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let mut source = f.workspace("source")?;
    source.checkout.data_home = Some(inv.home.clone());
    let (_database, original) = f.seeded(&source)?;
    let info = inv.snapshot(&source, &f.manifest, "baseline")?;
    assert!(info.path.starts_with(&inv.state));
    for (name, home) in [("local", None), ("home-target", Some(inv.home.clone()))] {
        let mut target = f.workspace(name)?;
        target.checkout.data_home = home;
        let id = target.checkout.id;
        inv.review_and_restore(&target, &f.manifest, "baseline")?;
        let record = inv.inspect(&target, &f.manifest)?.resource.unwrap();
        assert_eq!(record.restored_from.as_deref(), Some("baseline"));
        assert_eq!(
            record.data.starts_with(&inv.home),
            target.checkout.data_home.is_some()
        );
        assert_eq!(
            inv.runtime(id).join("data").exists(),
            target.checkout.data_home.is_none()
        );
        let db = Connection::open(record.data.join("shop.sqlite"))?;
        assert_eq!(
            db.query_row("SELECT label FROM items", [], |row| row.get::<_, String>(0))?,
            "wal record"
        );
        let file = record.data.join("uploads/file.txt");
        fs::write(&file, "changed")?;
        assert!(
            inv.review_and_restore(&target, &f.manifest, "baseline")
                .is_err()
        );
        assert_eq!(fs::read_to_string(file)?, "changed");
        assert!(inv.clone().begin(&target, &f.manifest)?.setup());
    }
    assert_eq!(
        fs::read_to_string(original.join("uploads/file.txt"))?,
        "original"
    );
    Ok(())
}

#[test]
fn cancellation_before_setup_preserves_a_fresh_claim() -> Result<()> {
    let f = Fixture::new()?;
    let workspace = f.workspace("cancelled")?;
    let denied = f
        .inventory
        .clone()
        .begin_checked(&workspace, &f.manifest, || {
            anyhow::bail!("cancelled after the inventory lock")
        });
    assert!(denied.is_err());
    let record = f
        .inventory
        .inspect(&workspace, &f.manifest)?
        .resource
        .context("lost initial claim")?;
    assert_eq!(record.generation, 0);
    assert_eq!(record.setup, Setup::Fresh);
    assert!(f.inventory.begin(&workspace, &f.manifest)?.setup());
    Ok(())
}

#[test]
fn generation_and_enrollment_bind_initial_setup_across_crash_and_rename() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let mut a = f.workspace("a")?;
    inv.inspect(&a, &f.manifest)?.allow_start()?;
    assert!(!inv.home.join(".local").exists());
    let start = inv.clone().begin(&a, &f.manifest)?;
    assert!(start.setup());
    assert!(inv.clone().begin(&a, &f.manifest).is_err());
    assert!(inv.inspect(&a, &f.manifest)?.allow_start().is_err());
    let interrupted = inv.clone().recover(&a, &f.manifest)?;
    assert!(interrupted.setup());
    interrupted.setup_completed()?;
    interrupted.setup_completed()?;
    let mut successor = a.clone();
    successor.generation += 1;
    successor.checkout.label = "renamed".into();
    assert!(!inv.clone().begin(&successor, &f.manifest)?.setup());
    assert!(start.setup_completed().is_err());
    assert!(inv.clone().recover(&a, &f.manifest).is_err());
    assert!(!inv.clone().recover(&successor, &f.manifest)?.setup());
    let record = inv.list()?.pop().unwrap();
    assert_eq!(record.generation, 2);
    assert_eq!(record.id, a.checkout.id);
    assert!(record.data.is_dir());
    let encoded = serde_json::to_string(&record)?;
    assert!(
        !encoded.contains("signup")
            && !encoded.contains("shop-aa")
            && !encoded.contains("do-not-print-me")
    );
    a.checkout.id = Uuid::nil();
    assert!(inv.inspect(&a, &f.manifest).is_err());
    Ok(())
}

#[test]
fn interrupted_setup_only_allows_the_exact_reviewed_decision() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let mut ws = f.workspace("review")?;
    ws.generation = 0;
    assert!(inv.clone().begin(&ws, &f.manifest).is_err());
    assert!(!inv.runtime(ws.checkout.id).join("data").exists());
    ws.generation = 1;
    let lost = inv.clone().begin(&ws, &f.manifest)?;
    assert!(lost.setup());
    assert!(
        inv.resolve_setup(&ws, &f.manifest, 2, Resolution::Completed)
            .is_err()
    );
    assert!(inv.inspect(&ws, &f.manifest)?.allow_start().is_err());
    inv.resolve_setup(&ws, &f.manifest, 1, Resolution::Retry)?;
    assert!(lost.setup_completed().is_err());
    assert!(inv.clone().begin(&ws, &f.manifest).is_err());
    ws.generation = 2;
    assert!(inv.clone().begin(&ws, &f.manifest)?.setup());
    assert!(
        inv.resolve_setup(&ws, &f.manifest, 1, Resolution::Retry)
            .is_err()
    );
    assert!(inv.inspect(&ws, &f.manifest)?.allow_start().is_err());
    inv.resolve_setup(&ws, &f.manifest, 2, Resolution::Completed)?;
    assert!(
        inv.resolve_setup(&ws, &f.manifest, 2, Resolution::Retry)
            .is_err()
    );
    ws.generation = 3;
    assert!(!inv.clone().begin(&ws, &f.manifest)?.setup());
    Ok(())
}

#[test]
fn independent_workspaces_with_identical_labels_get_private_data() -> Result<()> {
    let f = Fixture::new()?;
    let a = f.workspace("a")?;
    let b = f.workspace("b")?;
    let inventory = &f.inventory;
    assert_eq!(a.checkout.label, b.checkout.label);
    let (first, second) = std::thread::scope(|s| {
        let start = |ws: &Workspace| inventory.clone().begin(ws, &f.manifest);
        let a = s.spawn(move || start(&a));
        let b = s.spawn(move || start(&b));
        (a.join().unwrap(), b.join().unwrap())
    });
    first?.setup_completed()?;
    second?.setup_completed()?;
    let items = inventory.list()?;
    assert_eq!(items.len(), 2);
    assert_ne!(items[0].data, items[1].data);
    assert_ne!(items[0].compose_project(), items[1].compose_project());
    for record in &items {
        let path = inventory
            .home
            .join(format!(".local/share/parcela/resources/{}.json", record.id));
        assert_eq!(path.metadata()?.mode() & 0o777, 0o600);
        assert_eq!(record.data.metadata()?.mode() & 0o777, 0o700);
    }
    Ok(())
}

#[test]
fn replacement_stops_before_setup_until_owner_selects_empty_data() -> Result<()> {
    let mut f = Fixture::new()?;
    let a = f.workspace("a")?;
    let (db, data) = f.seeded(&a)?;
    let saved = f.inventory.snapshot(&a, &f.manifest, "backup")?;
    let old = f.inventory.list()?.pop().unwrap();
    let old_state = f.inventory.state.clone();
    f.inventory.state = f.root.path().canonicalize()?.join("new-state");
    private::directory(&f.inventory.state)?;
    f.inventory.enrollment = Uuid::new_v4();
    let new = f.workspace("a")?;
    let inv = &f.inventory;
    assert_eq!(inv.list()?.len(), 1);
    assert!(inv.inspect(&a, &f.manifest).is_err());
    assert!(inv.inspect(&new, &f.manifest)?.allow_start().is_err());
    assert!(inv.clone().begin(&new, &f.manifest).is_err());
    assert!(inv.review_and_restore(&new, &f.manifest, "backup").is_err());
    assert!(inv.choose_fresh(&new, &f.manifest, "stale").is_err());
    let fresh = inv.runtime(new.checkout.id).join("data");
    assert!(!fresh.exists());
    let view = inv.inspect(&new, &f.manifest)?;
    assert_eq!(view.retained[0].id, old.id.to_string());
    let choice = view.review()?.unwrap().token;
    let mut changed = new.clone();
    changed.checkout.data_home = Some(inv.home.clone());
    assert!(inv.choose_fresh(&changed, &f.manifest, &choice).is_err());
    inv.choose_fresh(&new, &f.manifest, &choice)?;
    assert!(inv.clone().begin(&new, &f.manifest)?.setup());
    assert_eq!(fs::read_dir(&fresh)?.count(), 0);
    assert!(inv.choose_fresh(&new, &f.manifest, &choice).is_err());
    assert!(saved.path.starts_with(old_state) && saved.path.is_dir());
    assert_eq!(
        fs::read_to_string(data.join("uploads/file.txt"))?,
        "original"
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM items", [], |r| r.get::<_, i64>(0))?,
        1
    );
    Ok(())
}

fn put_notice(inv: &Inventory, record: &serde_json::Value) -> Result<(PathBuf, String)> {
    let _lock = inv.lock()?;
    let bytes = serde_json::to_vec(record)?;
    let id = crate::machine::policy::digest(&bytes);
    let path = inv
        .home
        .join(".local/share/parcela/resources")
        .join(format!("{id}.retained"));
    private::write_bytes(&path, &bytes)?;
    Ok((path, id))
}

#[test]
fn retained_notices_match_path_project_or_checkout_without_opening_external_data() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let a = f.workspace("new")?;
    let data = inv.runtime(a.checkout.id).join("data");
    let other = serde_json::json!({
        "schema":1, "project":"other", "source":"/gone",
        "checkout_identity":"born:201:901", "data":"/absent/offline"
    });
    put_notice(inv, &other)?;
    inv.inspect(&a, &f.manifest)?.allow_start()?;
    for (field, value) in [
        ("project", serde_json::json!(f.manifest.project.id)),
        ("source", serde_json::json!(a.checkout.source)),
        ("checkout_identity", serde_json::json!(a.checkout.identity)),
    ] {
        let mut notice = other.clone();
        notice[field] = value;
        let (path, id) = put_notice(inv, &notice)?;
        let view = inv.inspect(&a, &f.manifest)?;
        assert!(view.resource.is_none() && view.retained.len() == 1);
        assert!(view.retained[0].external && view.retained[0].id == id);
        assert!(view.allow_start().unwrap_err().to_string().contains(&id));
        assert!(inv.clone().begin(&a, &f.manifest).is_err());
        assert!(!data.exists() && inv.list()?.is_empty());
        fs::remove_file(path)?;
    }
    let mut updated = other;
    updated["source"] = serde_json::json!(a.checkout.source);
    let (before, _) = put_notice(inv, &updated)?;
    let review =
        || -> Result<String> { Ok(inv.inspect(&a, &f.manifest)?.review()?.unwrap().token) };
    let stale = review()?;
    fs::remove_file(before)?;
    updated["data"] = serde_json::json!("/different/backup");
    let (after, _) = put_notice(inv, &updated)?;
    assert!(inv.choose_fresh(&a, &f.manifest, &stale).is_err());
    assert!(!data.exists());
    let current = review()?;
    inv.choose_fresh(&a, &f.manifest, &current)?;
    let reserved = checkout_identity(&data)?;
    assert!(inv.inspect(&a, &f.manifest)?.review()?.is_none());
    updated["data"] = serde_json::json!("/another/backup");
    let (extra, _) = put_notice(inv, &updated)?;
    let both = review()?;
    assert!(inv.inspect(&a, &f.manifest)?.allow_start().is_err());
    assert!(inv.clone().begin(&a, &f.manifest).is_err());
    assert!(inv.choose_fresh(&a, &f.manifest, &current).is_err());
    fs::remove_file(extra)?;
    assert!(inv.choose_fresh(&a, &f.manifest, &both).is_err());
    inv.inspect(&a, &f.manifest)?.allow_start()?;
    put_notice(inv, &updated)?;
    inv.choose_fresh(&a, &f.manifest, &review()?)?;
    assert_eq!(checkout_identity(&data)?, reserved);
    assert!(inv.clone().begin(&a, &f.manifest)?.setup());
    assert!(after.is_file() && data.is_dir());
    assert_eq!(fs::read_dir(data)?.count(), 0);
    Ok(())
}

#[test]
fn setup_gate_checks_late_retention_and_the_exact_pending_generation() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let mut ws = f.workspace("delayed")?;
    ws.checkout.data_home = Some(inv.home.clone());
    let start = inv.clone().begin(&ws, &f.manifest)?;
    drop(start.authorize_setup(&ws, &f.manifest)?);
    let (_, id) = put_notice(
        inv,
        &serde_json::json!({
            "schema":1, "project":"archived", "source":ws.checkout.source,
            "checkout_identity":"born:201:901", "data":"/absent/offline"
        }),
    )?;
    let view = inv.inspect(&ws, &f.manifest)?;
    assert!(view.review()?.is_none());
    assert!(
        start
            .authorize_setup(&ws, &f.manifest)
            .err()
            .unwrap()
            .to_string()
            .contains(&id)
    );
    inv.resolve_setup(&ws, &f.manifest, 1, Resolution::Retry)?;
    let review = inv.inspect(&ws, &f.manifest)?.review()?.unwrap();
    inv.choose_fresh(&ws, &f.manifest, &review.token)?;
    ws.generation = 2;
    let next = inv.clone().begin(&ws, &f.manifest)?;
    assert!(start.authorize_setup(&ws, &f.manifest).is_err());
    drop(next.authorize_setup(&ws, &f.manifest)?);
    Ok(())
}

#[test]
fn later_setup_after_a_run_without_a_hook_requires_review_and_keeps_existing_data() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let mut a = f.workspace("existing")?;
    let mut no_hook = Manifest::parse(MANIFEST)?;
    no_hook.hooks.setup = None;
    assert!(!inv.clone().begin(&a, &no_hook)?.setup());
    let data = inv.runtime(a.checkout.id).join("data");
    fs::write(data.join("preserve"), "original")?;
    a.generation += 1;
    let mut notice = serde_json::json!({
        "schema":1, "project":"shop", "source":"/gone",
        "checkout_identity":"device:10:200", "data":"/archived"
    });
    let (path, _) = put_notice(inv, &notice)?;
    let view = inv.inspect(&a, &f.manifest)?;
    assert!(view.allow_start().is_err());
    let confirm = view.review()?.unwrap().token;
    inv.choose_fresh(&a, &f.manifest, &confirm)?;
    fs::remove_file(path)?;
    notice["data"] = serde_json::json!("/other");
    put_notice(inv, &notice)?;
    assert!(inv.clone().begin(&a, &f.manifest).is_err());
    assert!(inv.choose_fresh(&a, &f.manifest, &confirm).is_err());
    let view = inv.inspect(&a, &f.manifest)?;
    let next = view.review()?.unwrap().token;
    inv.choose_fresh(&a, &f.manifest, &next)?;
    assert_eq!(fs::read_to_string(data.join("preserve"))?, "original");
    assert!(inv.clone().begin(&a, &f.manifest)?.setup());
    Ok(())
}

#[test]
fn invalid_retention_notice_blocks_setup_instead_of_disappearing() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let a = f.workspace("new")?;
    let mut notice = serde_json::json!({
        "schema":1,"project":"other","source":"/old", "checkout_identity":"born:201:901",
        "data":"/backup", "commands":["unexpected"]
    });
    let (path, _) = put_notice(inv, &notice)?;
    assert!(inv.clone().begin(&a, &f.manifest).is_err());
    fs::remove_file(&path)?;
    notice.as_object_mut().unwrap().remove("commands");
    for (field, value) in [
        ("project", "Demo"),
        ("project", "-bad-label"),
        ("checkout_identity", "born:bad"),
        ("checkout_identity", "born:1:02"),
        ("checkout_identity", "device:1:2:3"),
        ("checkout_identity", "device:1:-4"),
        ("checkout_identity", "volume:1:2"),
        ("source", "/gone\0tail"),
        ("data", "/old/../other"),
    ] {
        let mut invalid = notice.clone();
        invalid[field] = serde_json::json!(value);
        let (path, _) = put_notice(inv, &invalid)?;
        assert!(inv.clone().begin(&a, &f.manifest).is_err(), "{field}");
        fs::remove_file(path)?;
    }
    let (path, _) = put_notice(inv, &notice)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    assert!(inv.clone().begin(&a, &f.manifest).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let other = path.with_extension("copy");
    fs::hard_link(&path, &other)?;
    assert!(inv.clone().begin(&a, &f.manifest).is_err());
    fs::remove_file(&other)?;
    notice["project"] = serde_json::json!("changed");
    private::write_json(&path, &notice)?;
    assert!(inv.clone().begin(&a, &f.manifest).is_err());
    fs::rename(&path, &other)?;
    symlink(&other, &path)?;
    assert!(inv.clone().begin(&a, &f.manifest).is_err());
    Ok(())
}

#[test]
fn snapshot_contains_declared_files_and_wal_and_cannot_overwrite() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let a = f.workspace("first")?;
    let (_db, data) = f.seeded(&a)?;
    assert!(data.join("shop.sqlite-wal").is_file());
    let info = inv.snapshot(&a, &f.manifest, "baseline")?;
    assert_eq!(info.entries, 3);
    assert!(inv.snapshot(&a, &f.manifest, "baseline").is_err());
    assert!(!info.path.join("data/.env").exists());
    let b = f.workspace("second")?;
    inv.review_and_restore(&b, &f.manifest, "baseline")?;
    let target = inv.runtime(b.checkout.id).join("data");
    assert!(!target.join(".env").exists());
    assert_eq!(
        fs::read_to_string(target.join("uploads/file.txt"))?,
        "original"
    );
    let db = Connection::open(target.join("shop.sqlite"))?;
    assert_eq!(
        db.query_row("SELECT label FROM items", [], |row| row.get::<_, String>(0))?,
        "wal record"
    );
    db.execute_batch("UPDATE items SET label='new'")?;
    assert!(inv.review_and_restore(&b, &f.manifest, "baseline").is_err());
    assert_eq!(
        db.query_row("SELECT label FROM items", [], |row| row.get::<_, String>(0))?,
        "new"
    );
    assert!(inv.clone().begin(&b, &f.manifest)?.setup());
    Ok(())
}

#[test]
fn restore_options_require_a_fresh_target_and_matching_snapshot_origin() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let a = f.workspace("first")?;
    let b = f.workspace("second")?;
    let (_db, _data) = f.seeded(&a)?;
    inv.snapshot(&a, &f.manifest, "baseline")?;
    inv.snapshot(&a, &f.manifest, "changed")?;
    let mut record = inv.get(a.checkout.id)?.unwrap();
    record.snapshots.insert("missing".into(), "unknown".into());
    record.snapshots.insert("changed".into(), "stale".into());
    inv.save(&record)?;

    let options = inv.preview(&b, &f.manifest)?.restore_options;
    assert_eq!(options.len(), 1);
    assert_eq!(options[0].name, "baseline");
    assert_eq!(options[0].workspace, a.checkout.id);
    assert_eq!(options[0].path, a.checkout.source);
    assert!(!inv.runtime(b.checkout.id).join("data").exists());
    assert!(inv.preview(&a, &f.manifest)?.restore_options.is_empty());

    let different = Manifest::parse(&MANIFEST.replace("uploads", "public"))?;
    assert!(inv.preview(&b, &different)?.restore_options.is_empty());
    let mut other = inv.clone();
    other.enrollment = Uuid::new_v4();
    assert!(other.preview(&b, &f.manifest)?.restore_options.is_empty());
    record.project = "unrelated".into();
    inv.save(&record)?;
    assert!(inv.preview(&b, &f.manifest)?.restore_options.is_empty());
    Ok(())
}

#[test]
fn restore_options_are_bounded_without_restricting_manual_review() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let a = f.workspace("first")?;
    let b = f.workspace("second")?;
    let (_db, _data) = f.seeded(&a)?;
    for i in 0..9 {
        inv.snapshot(&a, &f.manifest, &format!("backup-{i}"))?;
    }
    let options = inv.preview(&b, &f.manifest)?.restore_options;
    assert_eq!(options.len(), 8);
    assert_eq!(options[0].name, "backup-0");
    assert_eq!(options[7].name, "backup-7");
    inv.review_and_restore(&b, &f.manifest, "backup-8")
}

#[test]
fn tampered_snapshot_cannot_replace_manifest_or_publish_partial_data() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let a = f.workspace("first")?;
    let (_db, _data) = f.seeded(&a)?;
    let info = inv.snapshot(&a, &f.manifest, "baseline")?;
    let b = f.workspace("next")?;
    let restored = inv.runtime(b.checkout.id).join("data");
    let path = info.path.join("manifest.json");
    let original = fs::read(&path)?;
    let mut altered: serde_json::Value = serde_json::from_slice(&original)?;
    altered["source"] = "/different/checkout".into();
    fs::write(&path, serde_json::to_vec(&altered)?)?;
    assert!(inv.review_and_restore(&b, &f.manifest, "baseline").is_err());
    assert!(!restored.exists());
    fs::write(path, original)?;
    fs::write(info.path.join("data/uploads/file.txt"), "changed")?;
    assert!(inv.review_and_restore(&b, &f.manifest, "baseline").is_err());
    assert!(!restored.exists());
    assert_eq!(inv.list()?.len(), 1);
    Ok(())
}

#[test]
fn checkout_replaced_during_copy_never_receives_data() -> Result<()> {
    restore_while_replacing(false)
}

#[test]
fn replaced_home_destination_cannot_receive_an_in_progress_restore() -> Result<()> {
    restore_while_replacing(true)
}

#[test]
fn restore_neither_publishes_nor_removes_a_replacement_staging_directory() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let original = f.workspace("original")?;
    let _data = f.seeded(&original)?;
    inv.snapshot(&original, &f.manifest, "baseline")?;
    let target = f.workspace("target")?;
    let snapshot = Snapshot::open(&inv.state, &f.manifest, "baseline")?;
    let source = inv.source(&target, &snapshot, "baseline")?;
    let publish = inv.prepare_restore(&target, &f.manifest, "baseline", &source)?;
    let runtime = inv.runtime(target.checkout.id);
    let path = fs::read_dir(&runtime)?.next().unwrap()?.path();
    fs::rename(&path, runtime.join("saved"))?;
    private::directory(&path)?;
    fs::write(path.join("owner-file"), "preserve")?;
    let err = publish().unwrap_err();
    assert!(
        err.to_string().contains("staging directory changed"),
        "{err:#}"
    );
    assert_eq!(fs::read_to_string(path.join("owner-file"))?, "preserve");
    assert!(!runtime.join("data").exists());
    assert!(inv.get(target.checkout.id)?.is_none());
    Ok(())
}

fn restore_while_replacing(home: bool) -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let a = f.workspace("first")?;
    let (_db, _data) = f.seeded(&a)?;
    inv.snapshot(&a, &f.manifest, "baseline")?;
    let mut b = f.workspace("target")?;
    b.checkout.data_home = home.then(|| inv.home.clone());
    let parent = inv.prepare_parent(&b)?;
    let replace = if home { &parent } else { &b.checkout.source };
    let snapshot = Snapshot::open(&inv.state, &f.manifest, "baseline")?;
    let source = inv.source(&b, &snapshot, "baseline")?;
    let publish = inv.prepare_restore(&b, &f.manifest, "baseline", &source)?;
    let staged = fs::read_dir(&parent)?.next().unwrap()?.path();
    fs::rename(replace, replace.with_file_name("moved"))?;
    private::directory(replace)?;
    let reason = if home {
        // Failure must not clean up a different directory at the old path.
        private::directory(&staged)?;
        fs::write(staged.join("keep"), "unrelated")?;
        "workspace changed during restore"
    } else {
        "checkout_replaced"
    };
    let err = publish().unwrap_err();
    assert!(err.to_string().contains(reason), "{err:#}");
    if home {
        assert_eq!(fs::read_to_string(staged.join("keep"))?, "unrelated");
    } else {
        assert_eq!(fs::read_dir(&parent)?.count(), 0);
    }
    assert!(!parent.join("data").exists());
    assert!(inv.get(b.checkout.id)?.is_none());
    Ok(())
}

#[test]
fn data_claim_and_recovery_require_the_original_checkout_and_repository() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let fresh = f.workspace("first")?;
    inv.inspect(&fresh, &f.manifest)?.allow_start()?;
    let original = &fresh.checkout.source;
    fs::rename(original, original.with_file_name("saved"))?;
    private::directory(original)?;
    assert!(inv.clone().begin(&fresh, &f.manifest).is_err());
    assert!(inv.list()?.is_empty());
    assert!(!inv.runtime(fresh.checkout.id).join("data").exists());

    let plain = f.workspace("second")?;
    let control = plain.checkout.source.join(".git");
    private::directory(&control)?;
    let git = plain.repin()?;
    inv.inspect(&git, &f.manifest)?.allow_start()?;
    let moved = control.with_file_name("original");
    fs::rename(&control, &moved)?;
    private::directory(&control)?;
    assert!(inv.claim(&git, &f.manifest, None).is_err());
    assert!(inv.list()?.is_empty());
    assert!(!inv.runtime(git.checkout.id).join("data").exists());
    fs::remove_dir(&control)?;
    fs::rename(&moved, &control)?;
    inv.clone().begin(&git, &f.manifest)?;
    fs::rename(&control, &moved)?;
    private::directory(&control)?;
    assert!(inv.clone().recover(&git, &f.manifest).is_err());
    Ok(())
}

#[test]
fn malformed_setup_and_linked_inventory_entries_block_reuse() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let ws = f.workspace("target")?;
    let start = inv.clone().begin(&ws, &f.manifest)?;
    let dir = inv.home.join(".local/share/parcela/resources");
    let path = dir.join(format!("{}.json", ws.checkout.id));
    let mut record = inv.list()?.pop().unwrap();
    record.generation += 1;
    private::write_json(&path, &record)?;
    assert!(inv.list().is_err());
    assert!(start.setup_completed().is_err());
    record.generation -= 1;
    private::write_json(&path, &record)?;
    fs::hard_link(&path, dir.join("second"))?;
    assert!(inv.list().is_err());
    assert!(start.setup_completed().is_err());
    Ok(())
}

#[test]
fn unclaimed_or_replaced_data_sources_and_private_roots_are_never_adopted() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let a = f.workspace("first")?;
    let b = f.workspace("second")?;
    let data = inv.runtime(a.checkout.id).join("data");
    private::directory(&data)?;
    fs::write(data.join("kept"), "keep this file")?;
    assert!(inv.clone().begin(&a, &f.manifest).is_err());
    let (_db, data_b) = f.seeded(&b)?;
    fs::rename(&data_b, data_b.with_file_name("old"))?;
    private::directory(&data_b)?;
    assert!(inv.inspect(&b, &f.manifest).is_err());
    let c = f.workspace("third")?;
    inv.clone().begin(&c, &f.manifest)?.setup_completed()?;
    fs::rename(&c.checkout.source, c.checkout.source.with_file_name("prev"))?;
    private::directory(&c.checkout.source)?;
    assert!(inv.inspect(&c, &f.manifest).is_err());
    let bad = inv.home.join(".local");
    fs::set_permissions(&bad, fs::Permissions::from_mode(0o777))?;
    assert!(inv.list().is_err());
    fs::rename(&bad, inv.home.join("moved"))?;
    symlink(Path::new("moved"), bad)?;
    assert!(inv.list().is_err());
    assert_eq!(fs::read_to_string(data.join("kept"))?, "keep this file");
    Ok(())
}

/// The private cluster is created and destroyed by scripts/check-native-data.
/// SQL belongs to this fixture. No service is inferred from an app manifest.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires scripts/check-native-data with a signed PostgreSQL package"]
fn retained_postgres() -> Result<()> {
    use std::process::Command;
    let host_ns = std::env::var_os("PARCELA_TEST_HOST_NS").context("missing private cluster")?;
    assert_ne!(fs::read_link("/proc/self/ns/net")?.as_os_str(), host_ns);
    let sql = |login: &str, database: &str, statement: &str| -> Result<String> {
        let output = Command::new("/usr/bin/psql")
            .env_clear()
            .args([
                "--no-psqlrc",
                "-Atw",
                "-v",
                "ON_ERROR_STOP=1",
                "-h",
                "/tmp/cluster",
                "-p",
                "36425",
                "-U",
                login,
                "-d",
                database,
                "-c",
                statement,
            ])
            .output()?;
        ensure!(
            output.status.success(),
            "query failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?.trim().to_string())
    };
    let admin = |statement: &str| sql("fixture", "postgres", statement);
    assert_eq!(admin("SHOW data_directory")?, "/tmp/cluster/server");
    assert_eq!(admin("SHOW listen_addresses")?, "");

    let mut f = Fixture::new()?;
    let mut a = f.workspace("a")?;
    let b = f.workspace("b")?;
    let create = |workspace: &Workspace, marker: &str| -> Result<String> {
        let launch = f.inventory.clone().begin(workspace, &f.manifest)?;
        assert!(launch.setup());
        let id = format!("shop_{}", workspace.checkout.id.simple());
        admin(&format!("CREATE ROLE {id} LOGIN"))?;
        admin(&format!("CREATE DATABASE {id} OWNER {id}"))?;
        admin(&format!("REVOKE ALL ON DATABASE {id} FROM PUBLIC"))?;
        sql(
            &id,
            &id,
            &format!("CREATE TABLE items(label TEXT); INSERT INTO items VALUES ('{marker}')"),
        )?;
        launch.setup_completed()?;
        Ok(id)
    };
    let first = create(&a, "first")?;
    let second = create(&b, "second")?;
    let read = "SELECT label FROM items";
    assert_ne!(first, second);
    assert_eq!(sql(&first, &first, read)?, "first");
    assert_eq!(sql(&second, &second, read)?, "second");
    assert!(sql(&first, &second, read).is_err() && sql(&second, &first, read).is_err());
    let original = a.checkout.source.clone();
    a.checkout.source = original.with_file_name("renamed");
    fs::rename(&original, &a.checkout.source)?;
    f.inventory.reconnect(&original, &a, &f.manifest)?;
    a.generation += 1;
    assert!(!f.inventory.clone().begin(&a, &f.manifest)?.setup());
    assert_eq!(sql(&first, &first, read)?, "first");
    f.inventory.enrollment = Uuid::new_v4();
    f.inventory.state = f.root.path().canonicalize()?.join("new-state");
    private::directory(&f.inventory.state)?;
    let replacement = f.workspace("a")?;
    assert!(
        f.inventory
            .clone()
            .begin(&replacement, &f.manifest)
            .is_err()
    );
    assert_eq!(sql(&first, &first, read)?, "first");
    assert_eq!(sql(&second, &second, read)?, "second");
    Ok(())
}

impl Inventory {
    fn review_and_restore(&self, w: &Workspace, m: &Manifest, name: &str) -> Result<()> {
        let source = self.review_source(w, m, name)?;
        self.restore(w, m, name, &source)
    }
}

#[test]
fn retirement_only_reports_the_registration_owners_saved_inventory() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let workspace = f.workspace("old")?;
    assert!(inv.retirement(&workspace)?.is_none());
    let (_db, data) = f.seeded(&workspace)?;
    inv.snapshot(&workspace, &f.manifest, "baseline")?;
    let mut record = inv.get(workspace.checkout.id)?.unwrap();
    let mut binding = serde_json::json!({
        "context":"rootless", "daemon":"test-engine-01234567", "project":record.compose_project(),
        "enrollment":record.enrollment, "resource":record.id, "claim":Uuid::new_v4(),
        "services":["cache"], "networks":["private"], "volumes":["cache_data"],
        "observed":{"containers":{"cache":"a".repeat(64)}, "networks":{"private":"b".repeat(64)},
            "retained_volumes":{"cache_data":"2026-01-01"}}
    });
    record.compose = Some(serde_json::from_value(binding.clone())?);
    inv.save(&record)?;
    let source = &workspace.checkout.source;
    fs::rename(source, source.with_file_name("moved"))?;
    let saved = inv.retirement(&workspace)?.unwrap();
    assert_eq!(saved["data"], serde_json::json!(data));
    assert_eq!(saved["snapshots"], serde_json::json!(["baseline"]));
    assert_eq!(saved["compose"]["observed"], binding["observed"]);
    assert!(saved["compose"].get("claim").is_none());
    assert!(saved.get("checkout_identity").is_none());
    let mut foreign = inv.clone();
    foreign.enrollment = Uuid::new_v4();
    assert!(foreign.retirement(&workspace).is_err());
    binding["resource"] = serde_json::json!(Uuid::new_v4());
    record.compose = Some(serde_json::from_value(binding)?);
    inv.save(&record)?;
    assert!(inv.retirement(&workspace).is_err());
    Ok(())
}

#[test]
fn same_label_cannot_substitute_an_unreviewed_source() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let a = f.workspace("first")?;
    let b = f.workspace("second")?;
    let c = f.workspace("third")?;
    let (_db, _data) = f.seeded(&a)?;
    inv.snapshot(&a, &f.manifest, "baseline")?;
    let snap = Snapshot::open(&inv.state, &f.manifest, "baseline")?;
    let source = inv.source(&b, &snap, "baseline")?;
    assert_eq!(source.path, a.checkout.source);
    assert_eq!(source.workspace, a.checkout.id);
    let mut other = source.clone();
    other.path = c.checkout.source;
    other.workspace = c.checkout.id;
    assert!(inv.restore(&b, &f.manifest, "baseline", &other).is_err());
    other = source.clone();
    other.seal.clear();
    assert!(inv.restore(&b, &f.manifest, "baseline", &other).is_err());
    inv.restore(&b, &f.manifest, "baseline", &source)
}

#[test]
fn reconnect_updates_only_the_recorded_path_and_retries_after_interruption() -> Result<()> {
    let f = Fixture::new()?;
    let inventory = &f.inventory;
    let mut workspace = f.workspace("old")?;
    let (_conn, data) = f.seeded(&workspace)?;
    inventory.snapshot(&workspace, &f.manifest, "saved")?;
    let mut original = inventory.list()?.pop().unwrap();
    let previous = workspace.checkout.source.clone();
    workspace.checkout.source = previous.with_file_name("new");
    fs::rename(&previous, &workspace.checkout.source)?;
    assert!(inventory.inspect(&workspace, &f.manifest).is_err());
    assert!(inventory.reconnect(&data, &workspace, &f.manifest).is_err());
    // The process can die after the new inventory file is durable but
    // before the catalog transaction commits. The same request completes it.
    for _ in 0..2 {
        inventory.reconnect(&previous, &workspace, &f.manifest)?;
    }
    let record = inventory
        .inspect(&workspace, &f.manifest)?
        .resource
        .unwrap();
    original.source = workspace.checkout.source.clone();
    assert_eq!(
        serde_json::to_value(record)?,
        serde_json::to_value(original)?
    );
    assert_eq!(
        fs::read_to_string(data.join("uploads/file.txt"))?,
        "original"
    );
    workspace.generation += 1;
    assert!(!inventory.clone().begin(&workspace, &f.manifest)?.setup());
    Ok(())
}

#[test]
fn reconnect_cannot_adopt_retained_or_replaced_data() -> Result<()> {
    let f = Fixture::new()?;
    let inv = &f.inventory;
    let a = f.workspace("first")?;
    let (_conn, data) = f.seeded(&a)?;
    let mut new = f.workspace("next")?;
    let prev = new.checkout.source.clone();
    fs::rename(
        &a.checkout.source,
        a.checkout.source.with_file_name("saved"),
    )?;
    fs::rename(&prev, &a.checkout.source)?;
    new.checkout.source = a.checkout.source.clone();
    let err = inv.reconnect(&prev, &new, &f.manifest).unwrap_err();
    assert!(err.to_string().contains("retained_data"));
    assert_eq!(inv.list()?.len(), 1);
    let mut moved = a.clone();
    moved.checkout.source = a.checkout.source.with_file_name("saved");
    fs::rename(&data, data.with_file_name("retained"))?;
    private::directory(&data)?;
    assert!(
        inv.reconnect(&a.checkout.source, &moved, &f.manifest)
            .is_err()
    );
    assert_eq!(inv.list()?[0].source, a.checkout.source);
    Ok(())
}
