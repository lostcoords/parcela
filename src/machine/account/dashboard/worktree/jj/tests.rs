use super::super::{Action, Catalog, Plan, Request, private};
use crate::project::discovery;
use anyhow::{Result, ensure};
use serde_json::json;
use std::{fs, os::unix::fs::symlink, path::Path, process::Command};

const MANIFEST: &str =
    "version: 1\nproject: demo\nservices:\n  web: {command: 'touch service-ran'}\n";

// Only fixtures use a normal jj command to record changes. The owner action
// must never record anything in the original checkout, including untracked files.
fn fixture_jj(root: &Path, args: &[&str]) -> Result<()> {
    let result = Command::new(std::env::var_os("PARCELA_TEST_JJ").unwrap_or_else(|| "jj".into()))
        .current_dir(root)
        .env_clear()
        // The fixture may use Homebrew's unlinked jj. Production discovery
        // validates the executable independently of this setup command.
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root.parent().unwrap())
        .env("XDG_CONFIG_HOME", root.parent().unwrap().join("config"))
        .env("XDG_DATA_HOME", root.parent().unwrap().join("data"))
        .env("XDG_CACHE_HOME", root.parent().unwrap().join("cache"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("JJ_CONFIG", "")
        .args(args)
        .output()?;
    ensure!(
        result.status.success(),
        "failed to prepare jj fixture: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

#[test]
fn records_only_the_reviewed_revision_in_a_stopped_sibling() -> Result<()> {
    for (mode, relative) in [("--colocate", "apps/web"), ("--no-colocate", "")] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let repo = root.join("demo");
        let project = repo.join(relative);
        fs::create_dir_all(&project)?;
        fixture_jj(&repo, &["git", "init", mode])?;
        let file = project.join("parcela.yaml");
        fs::write(&file, MANIFEST)?;
        fs::write(repo.join("tracked"), "recorded")?;
        fixture_jj(&repo, &["describe", "-m", "fixture"])?;
        let mut account = crate::machine::policy::tests::fixture().accounts.remove(0);
        let state = root.join("state");
        private::directory(&state)?;
        account.fixture_state = Some(state);
        let mut db = Catalog::open(&account, true)?;
        let item = db.register(&project, None)?;
        let recorded = discovery::dashboard(&repo, "jj")?.entries[0]
            .jj_commit
            .clone()
            .unwrap();
        let dirty = MANIFEST.replace("service-ran", "dirty");
        fs::write(&file, &dirty)?;
        fs::write(repo.join("tracked"), "edited")?;
        fs::write(repo.join("untracked"), "private")?;
        let review = |name: &str| Plan::review(&account, &item, &Request::Create(name.into()));
        let legacy = repo.join(".jj/repo/config.toml");
        fs::write(&legacy, "# fixture\n")?;
        assert!(review("trial").is_err());
        assert_eq!(fs::read_to_string(&legacy)?, "# fixture\n");
        assert!(!repo.join(".jj/repo/config-id").exists());
        fs::remove_file(legacy)?;
        let ids = [
            repo.join(".jj/repo/config-id"),
            repo.join(".jj/workspace-config-id"),
        ];
        for id in &ids {
            fs::write(id, "acbd1234567890abcdef")?;
        }
        let plan = review("trial")?;
        let sibling = root.join("demo-trial");
        assert_eq!(plan.view["commit"], recorded);
        assert_eq!(plan.view["root"], json!(sibling));
        assert_eq!(
            Path::new(plan.view["path"].as_str().unwrap()),
            sibling.join(relative)
        );
        assert_eq!(plan.view["vcs"], "jj");
        assert!(!plan.view.to_string().contains("touch"));
        assert!(!sibling.exists());
        plan.register(&account, &item.checkout)?;
        assert_eq!(
            fs::read_to_string(sibling.join(relative).join("parcela.yaml"))?,
            MANIFEST
        );
        assert_eq!(fs::read_to_string(sibling.join("tracked"))?, "recorded");
        assert!(!sibling.join("untracked").exists());
        assert!(!sibling.join(".git").exists());
        assert!(!sibling.join(relative).join("service-ran").exists());
        assert_eq!(fs::read_to_string(file)?, dirty);
        assert_eq!(fs::read_to_string(repo.join("tracked"))?, "edited");
        assert_eq!(fs::read_to_string(repo.join("untracked"))?, "private");
        assert!(review("trial").is_err());
        let entries = discovery::dashboard(&repo, "jj")?.entries;
        assert!(
            entries
                .iter()
                .any(|row| row.source == repo && row.jj_commit.as_ref() == Some(&recorded))
        );
        let child = entries.iter().find(|row| row.source == sibling).unwrap();
        assert_eq!(child.name.as_deref(), Some("trial"));
        let all = db.all(false)?;
        assert_eq!(all.len(), 2);
        let linked = all
            .iter()
            .find(|i| i.checkout.source == sibling.join(relative))
            .unwrap();
        assert_eq!(linked.checkout.label, "trial");
        assert!(linked.lease.is_none());
        let further = Plan::review(&account, linked, &Request::Create("another".into()))?;
        assert_eq!(further.view["commit"], json!(child.jj_commit));
        assert_eq!(further.view["root"], json!(root.join("demo-another")));
        further.register(&account, &linked.checkout)?;
        for id in &ids {
            assert_eq!(fs::read_to_string(id)?, "acbd1234567890abcdef");
        }
    }
    Ok(())
}

#[test]
fn stale_or_unsafe_jj_approvals_do_not_register_or_overwrite_anything() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let repo = root.join("demo");
    private::directory(&repo)?;
    fixture_jj(&repo, &["git", "init", "--colocate"])?;
    let file = repo.join("parcela.yaml");
    fs::write(&file, MANIFEST)?;
    fixture_jj(&repo, &["describe", "-m", "fixture"])?;
    let mut account = crate::machine::policy::tests::fixture().accounts.remove(0);
    let state = root.join("state");
    private::directory(&state)?;
    account.fixture_state = Some(state);
    let mut db = Catalog::open(&account, true)?;
    let item = db.register(&repo, None)?;
    let review = |name: &str| Plan::review(&account, &item, &Request::Create(name.into()));
    for invalid in ["default", "../escape", "--untrusted", "@-", "trial/path"] {
        assert!(review(invalid).is_err());
    }
    let stale = review("trial")?;
    fixture_jj(&repo, &["describe", "-m", "replacement"])?;
    assert_ne!(review("trial")?.proof, stale.proof);
    assert!(stale.register(&account, &item.checkout).is_err());
    let destination = root.join("demo-trial");
    assert!(!destination.exists());
    let collision = review("trial")?;
    symlink(&repo, &destination)?;
    assert!(collision.register(&account, &item.checkout).is_err());
    assert!(destination.is_symlink());
    fs::remove_file(&destination)?;

    for invalid in [
        "invalid: [",
        &MANIFEST.replace("project: demo", "project: foreign"),
    ] {
        fs::write(&file, invalid)?;
        fixture_jj(&repo, &["describe", "-m", "unsafe"])?;
        fs::write(&file, MANIFEST)?;
        assert!(review("trial").is_err());
    }
    // jj file show also accepts a directory and concatenates its contents.
    fs::remove_file(&file)?;
    fs::create_dir(&file)?;
    fs::write(file.join("nested"), MANIFEST)?;
    fixture_jj(&repo, &["describe", "-m", "directory"])?;
    fs::remove_file(file.join("nested"))?;
    fs::remove_dir(&file)?;
    fs::write(&file, MANIFEST)?;
    assert!(review("trial").is_err());
    fs::remove_file(&file)?;
    symlink("other.yaml", &file)?;
    fs::write(repo.join("other.yaml"), MANIFEST)?;
    fixture_jj(&repo, &["describe", "-m", "symlink"])?;
    fs::remove_file(&file)?;
    fs::write(&file, MANIFEST)?;
    assert!(review("trial").is_err());
    fixture_jj(&repo, &["describe", "-m", "repaired"])?;

    // Simulate an unexpected change to materialized bytes.
    let mut mismatch = review("trial")?;
    let Action::Jj(plan, ..) = &mut mismatch.action else {
        panic!("wrong creation backend")
    };
    plan.fingerprint.clear();
    assert!(mismatch.register(&account, &item.checkout).is_err());
    assert!(destination.join("parcela.yaml").is_file());
    assert!(db.all(false)? == std::slice::from_ref(&item));
    Ok(())
}
