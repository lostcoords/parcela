use super::*;
use crate::{machine::ipc, review::authority::Authority};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, Permissions},
    os::unix::fs::{PermissionsExt, symlink},
};
use tempfile::TempDir;
use uuid::Uuid;

fn enrollment() -> Assignment {
    Assignment {
        installation: Uuid::new_v4(),
        revision: Uuid::new_v4(),
        account: Uuid::new_v4(),
        control: "review.example.org".to_owned(),
        edge_uid: 225,
        review_uid: 226,
    }
}

fn settings() -> Settings {
    Settings {
        client_id: "Iv1Fixture".to_owned(),
        installation: 23,
        repository: 19,
        slug: "team/shop".to_owned(),
        reviewers: [7].into(),
        authors: [5].into(),
        execution: Some(ExecutionSettings {
            budget_id: uuid::Uuid::new_v4(),
            recover_after_reboot: None,
            manifest_sha256: "b".repeat(64),
            emulator_sha256: "a".repeat(64),
            max_lifetime_seconds: 300,
        }),
    }
}

fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir(path)?;
    fs::set_permissions(path, Permissions::from_mode(0o700))?;
    Ok(())
}

fn state() -> Result<TempDir> {
    let state = tempfile::tempdir()?;
    let credentials = state.path().join("credentials");
    private_dir(&credentials)?;
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256)?.serialize_pem();
    for (name, value) in [
        ("client.secret", "synthetic-client\r\n"),
        ("github.pem", &key),
    ] {
        let path = credentials.join(name);
        fs::write(&path, value)?;
        fs::set_permissions(path, Permissions::from_mode(0o400))?;
    }
    Ok(state)
}

fn open(settings: Settings, state: &TempDir) -> Result<Loaded> {
    let policy = settings.policy(&enrollment())?;
    settings.open(policy, ipc::uid(), state.path(), state.path())
}

#[test]
fn assignment_and_operator_policy_are_separate_and_strict() -> Result<()> {
    let mut assignment = enrollment();
    let mut policy = serde_json::to_value(settings())?;
    serde_json::from_value::<Settings>(policy.clone())?.validate(&assignment)?;
    for field in [
        "account",
        "revision",
        "control",
        "review_uid",
        "secret",
        "key",
    ] {
        policy[field] = json!("extra");
        assert!(serde_json::from_value::<Settings>(policy.clone()).is_err());
        policy.as_object_mut().unwrap().remove(field);
    }
    policy["execution"]["prefix"] = json!("/tmp");
    assert!(serde_json::from_value::<Settings>(policy).is_err());

    for (field, value) in [
        ("authors", json!([])),
        ("reviewers", json!([1_u64 << 53])),
        ("repository", json!(0)),
        ("installation", json!(0)),
        ("slug", json!("owner/../repo")),
        ("client_id", json!("has space")),
    ] {
        let mut policy = serde_json::to_value(settings())?;
        policy[field] = value;
        assert!(
            serde_json::from_value::<Settings>(policy)?
                .validate(&assignment)
                .is_err()
        );
    }
    for (field, value) in [
        ("budget_id", json!(uuid::Uuid::nil())),
        ("recover_after_reboot", json!(uuid::Uuid::nil())),
        ("max_lifetime_seconds", json!(301)),
        ("max_lifetime_seconds", json!(0)),
        ("manifest_sha256", json!("0".repeat(64))),
        ("emulator_sha256", json!("A".repeat(64))),
    ] {
        let mut policy = serde_json::to_value(settings())?;
        policy["execution"][field] = value;
        assert!(
            serde_json::from_value::<Settings>(policy)?
                .validate(&assignment)
                .is_err()
        );
    }
    assignment.review_uid = if ipc::uid() == 226 { 227 } else { 226 };
    let error = settings().load(&assignment).err().unwrap();
    assert!(error.to_string().contains("service identity"));
    assignment.review_uid = assignment.edge_uid;
    assert!(settings().validate(&assignment).is_err());
    assignment = enrollment();
    assignment.revision = Uuid::nil();
    assert!(settings().validate(&assignment).is_err());
    Ok(())
}

#[test]
fn credentials_bind_both_clients_and_execution_failure_retains_the_inbox() -> Result<()> {
    let state = state()?;
    let mut settings = settings();
    let budget = state.path().join("budget");
    let loaded = open(settings.clone(), &state)?;
    assert_eq!(loaded.execution_issue, Some(ExecutionIssue::Budget));
    assert!(loaded.execution.is_none() && loaded.maintenance.is_none() && !budget.exists());
    private_dir(&budget)?;
    let loaded = open(settings.clone(), &state)?;
    assert_eq!(loaded.execution_issue, Some(ExecutionIssue::Budget));
    assert!(loaded.maintenance.is_none());
    assert!(fs::read_dir(&budget)?.next().is_none());
    let id = Budget::provision_pinned(&budget)?;
    let db = rusqlite::Connection::open(budget.join("review.sqlite3"))?;
    db.execute(
        "INSERT INTO runs(run,audit,finished,outcome) VALUES ('old','{}',1,'cancelled')",
        [],
    )?;
    let loaded = open(settings.clone(), &state)?;
    assert_eq!(loaded.execution_issue, Some(ExecutionIssue::Budget));
    assert!(loaded.maintenance.is_none() && loaded.execution.is_none());
    let vm = settings.execution.as_mut().unwrap();
    vm.budget_id = id;
    let run = Uuid::new_v4();
    vm.recover_after_reboot = Some(run);
    let loaded = open(settings.clone(), &state)?;
    assert_eq!(loaded.execution_issue, Some(ExecutionIssue::Image));
    assert!(loaded.execution.is_none());
    let maintenance = loaded.maintenance.unwrap();
    assert_eq!(maintenance.recover_after_reboot, Some(run));
    assert!(maintenance.budget.pending()?.is_none());
    // Loading a policy does not own the service lock yet.
    let count: u32 = db.query_one("SELECT count(*) FROM runs", [], |r| r.get(0))?;
    assert_eq!(count, 1);
    let authority = Authority::new(loaded.policy, loaded.github)?;
    loaded.app.bind(&authority)?;

    settings.execution = None;
    let document = serde_json::to_value(&settings)?;
    assert!(document.get("execution").is_none());
    let loaded = open(serde_json::from_value(document)?, &state)?;
    assert_eq!(loaded.execution_issue, None);
    assert!(loaded.execution.is_none() && loaded.maintenance.is_none());
    Ok(())
}

#[test]
fn malformed_or_redirected_credentials_are_fatal_and_redacted() -> Result<()> {
    let state = state()?;
    let credentials = state.path().join("credentials");
    let secret = credentials.join("client.secret");
    let key = credentials.join("github.pem");
    let reject = || {
        let error = open(settings(), &state).err().unwrap();
        let message = format!("{error:#}");
        assert!(!message.contains("synthetic") && !message.contains("PRIVATE KEY"));
    };
    let backup = state.path().join("copy");
    fs::hard_link(&secret, &backup)?;
    reject();
    fs::remove_file(&secret)?;
    symlink(&backup, &secret)?;
    reject();
    fs::remove_file(&secret)?;
    fs::rename(&backup, &secret)?;
    fs::set_permissions(&secret, Permissions::from_mode(0o640))?;
    reject();
    fs::set_permissions(&secret, Permissions::from_mode(0o600))?;
    for invalid in [
        "",
        "\n",
        "synthetic secret",
        "synthetic\n\n",
        &"x".repeat(1025),
    ] {
        fs::write(&secret, invalid)?;
        reject();
    }
    fs::write(&secret, "synthetic-client")?;
    let pem = fs::read_to_string(&key)?;
    fs::set_permissions(&key, Permissions::from_mode(0o600))?;
    for invalid in [
        format!("{pem}{pem}"),
        format!("synthetic\n{pem}"),
        format!("{pem}synthetic"),
        "-----BEGIN PRIVATE KEY-----\nsynthetic\n-----END PRIVATE KEY-----".into(),
        rcgen::KeyPair::generate()?.serialize_pem(),
        "x".repeat(16385),
    ] {
        fs::write(&key, invalid)?;
        reject();
    }
    fs::write(&key, pem)?;
    fs::set_permissions(&credentials, Permissions::from_mode(0o750))?;
    reject();
    fs::set_permissions(&credentials, Permissions::from_mode(0o700))?;
    fs::rename(&credentials, &backup)?;
    symlink(&backup, &credentials)?;
    reject();
    Ok(())
}

#[test]
fn preflight_binds_the_manifest_and_both_boot_files_without_consuming_them() -> Result<()> {
    let root = tempfile::tempdir()?;
    let policy = settings().policy(&enrollment())?;
    let mut execution = settings().execution.unwrap();
    let hash = |bytes: &[u8]| {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let artifact = |bytes: &[u8]| json!({"bytes": bytes.len(), "sha256": hash(bytes)});
    let manifest = serde_json::to_vec(&json!({
        "version": 1, "account": policy.account, "repository": policy.repository, "slug": policy.slug,
        "scope": "app", "root": ".", "recipe": "offline",
        "kernel": artifact(b"kernel"), "initrd": artifact(b"initrd")
    }))?;
    let path = root.path();
    fs::write(path.join("manifest.json"), &manifest)?;
    fs::write(path.join("kernel"), b"kernel")?;
    fs::write(path.join("initrd"), b"initrd")?;
    let open = |name: &str| Ok(File::open(path.join(name))?);
    assert!(execution.images(&policy, open).is_err());
    execution.manifest_sha256 = hash(&manifest);
    let (_, mut kernel, mut initrd) = execution.images(&policy, open)?;
    let mut bytes = Vec::new();
    kernel.read_to_end(&mut bytes)?;
    initrd.read_to_end(&mut bytes)?;
    assert_eq!(bytes, b"kernelinitrd");
    assert!(
        execution
            .images(&settings().policy(&enrollment())?, open)
            .is_err()
    );
    for file in ["kernel", "initrd"] {
        fs::write(path.join(file), b"wrong!")?;
        assert!(execution.images(&policy, open).is_err());
        fs::write(path.join(file), file)?;
    }
    File::create(path.join("manifest.json"))?.set_len(MAX_MANIFEST_BYTES as u64 + 1)?;
    assert!(execution.images(&policy, open).is_err());
    Ok(())
}
