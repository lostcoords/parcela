mod fixtures;

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

const CONFIG: &str = "version: 1\nproject: sandbox\nservices:\n  worker: {command: 'exec sleep 300'}\ndata:\n  files: [uploads]\n  sqlite: [app.sqlite3]\ntasks:\n  seed: {command: python3 seed.py}\n";

struct Fixture {
    _temp: TempDir,
    source: PathBuf,
    state: PathBuf,
}
impl Fixture {
    fn new(jj: bool) -> Self {
        let temp = TempDir::new().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let source = root.join("source");
        let state = root.join("state");
        if jj {
            success(
                Command::new("jj")
                    .args(["git", "init", "--colocate"])
                    .arg(&source),
            );
        } else {
            success(Command::new("git").arg("init").arg(&source));
        }
        fs::write(source.join("parcela.yaml"), CONFIG).unwrap();
        fs::write(source.join("seed.py"), "import os, sqlite3\nfrom pathlib import Path\np=Path(os.environ['PARCELA_DATA_DIR'])\n(p/'uploads').mkdir(exist_ok=True)\n(p/'uploads/fixture.txt').write_text('fixture')\nwith sqlite3.connect(p/'app.sqlite3') as db:\n db.execute('CREATE TABLE IF NOT EXISTS items(value TEXT)')\n db.execute(\"INSERT INTO items VALUES ('seed')\")\n").unwrap();
        if jj {
            success(Command::new("jj").arg("-R").arg(&source).args([
                "--config",
                "signing.behavior='drop'",
                "describe",
                "-m",
                "fixture",
            ]));
        } else {
            success(
                Command::new("git")
                    .arg("-C")
                    .arg(&source)
                    .args(["add", "."]),
            );
            success(Command::new("git").arg("-C").arg(&source).args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "-m",
                "fixture",
            ]));
        }
        Self {
            _temp: temp,
            source,
            state,
        }
    }
    fn run(&self, args: &[&str]) -> Output {
        self.at(&self.source, args)
    }
    fn at(&self, path: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_parcela"))
            .arg("--state-dir")
            .arg(&self.state)
            .arg("--path")
            .arg(path)
            .arg("--json")
            .env("PARCELA_NO_TRUST", "1")
            .args(args)
            .output()
            .unwrap()
    }
    fn value(&self, args: &[&str]) -> Value {
        value(self.run(args))
    }
    fn target(&self, id: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_parcela"))
            .arg("--state-dir")
            .arg(&self.state)
            .args(["--json", "--workspace", id])
            .env("PARCELA_NO_TRUST", "1")
            .args(args)
            .output()
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.run(&["down", "--all-projects"]);
        let _ = self.run(&["proxy", "stop"]);
    }
}
fn success(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}
fn value(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
fn data(f: &Fixture, id: &str) -> PathBuf {
    PathBuf::from(
        value(f.target(id, &["context"]))["runtime_dir"]
            .as_str()
            .unwrap(),
    )
    .join("data")
}

#[test]
fn create_makes_registered_git_and_jj_checkouts_without_starting_them() {
    for jj in [false, true] {
        let f = Fixture::new(jj);
        let made = f.value(&["create", "trial"]);
        let source = PathBuf::from(made["workspace"]["source"].as_str().unwrap());
        let id = made["workspace"]["id"].as_str().unwrap();
        assert_ne!(source, f.source);
        assert_eq!(
            fs::read_to_string(source.join("parcela.yaml")).unwrap(),
            CONFIG
        );
        assert_eq!(made["checkout"]["vcs"], if jj { "jj" } else { "git" });
        assert_eq!(made["workspace"]["label"], "trial");
        assert_eq!(value(f.target(id, &["status"]))["state"], "stopped");
        assert!(!data(&f, id).exists());
        assert!(!f.state.join("proxy").exists());
        let output = f.run(&["create", "trial"]);
        assert!(!output.status.success());
        assert_eq!(
            fs::read_to_string(source.join("parcela.yaml")).unwrap(),
            CONFIG
        );
        value(f.target(id, &["doctor", "--caddy", "/nonexistent/caddy"]));
        let first = value(f.target(id, &["up", "--detach"]));
        assert_eq!(first["live"]["state"], "ready");
        value(f.target(id, &["down"]));
    }
}

#[test]
fn create_up_returns_one_ready_result_for_a_branch_or_jj_workspace() {
    for jj in [false, true] {
        let f = Fixture::new(jj);
        let mut args = vec!["create", "trial", "--up", "--no-share"];
        if !jj {
            args.extend(["--new-branch", "feature/trial"]);
        }
        let made = f.value(&args);
        let id = made["workspace"]["id"].as_str().unwrap();
        assert_eq!(made["checkout"]["source"], made["workspace"]["source"]);
        assert_eq!(made["workspace"]["label"], "trial");
        if !jj {
            assert_eq!(made["checkout"]["branch"], "feature/trial");
        }
        assert_eq!(made["detached"], true);
        assert_eq!(made["state"], "ready");
        assert_eq!(made["live"]["state"], "ready");
        assert_eq!(value(f.target(id, &["status"]))["state"], "ready");
        value(f.target(id, &["down"]));
    }
}

#[test]
fn sharing_defaults_never_start_create_and_no_share_overrides_the_environment() {
    let f = Fixture::new(false);
    for (name, flags, expected) in [
        ("preview", &[][..], "stopped"),
        ("private", &["--up", "--no-share"][..], "ready"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_parcela"))
            .arg("--state-dir")
            .arg(&f.state)
            .arg("--path")
            .arg(&f.source)
            .env("PARCELA_NO_TRUST", "1")
            .env("PARCELA_DOMAIN", "example.invalid")
            .env("PARCELA_DOMAIN_PORT", "invalid")
            .args(["--json", "create", name])
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(value(output)["state"], expected);
    }
    assert!(!f.state.join("proxy").exists());
}

#[test]
fn create_requires_up_for_sharing_flags_and_keeps_checkout_on_failed_start() {
    let f = Fixture::new(true);
    for flag in ["--no-share", "--lan", "--tailscale"] {
        let output = f.run(&["create", "trial", flag]);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("require --up"));
        assert!(!f.source.with_file_name("source-trial").exists());
    }
    let config = format!("{CONFIG}hooks:\n  prestart: {{command: 'exit 3'}}\n");
    fs::write(f.source.join("parcela.yaml"), &config).unwrap();
    let failure = f.run(&["create", "trial", "--up", "--no-share"]);
    assert!(!failure.status.success());
    let message = String::from_utf8_lossy(&failure.stderr);
    assert!(
        message.contains("checkout retained at") && message.contains("--workspace"),
        "{message}"
    );
    let path = f.source.with_file_name("source-trial");
    assert_eq!(
        fs::read_to_string(path.join("parcela.yaml")).unwrap(),
        config
    );
    let status = value(f.at(&path, &["status", "--current"]));
    assert_eq!(status["workspace"]["label"], "trial");
    assert_ne!(status["state"], "ready");
}

#[test]
fn snapshots_clone_declared_data_and_sqlite_wal_without_copying_secrets_or_overwriting() {
    let f = Fixture::new(true);
    let first = f.value(&["create", "first"]);
    let id = first["workspace"]["id"].as_str().unwrap();
    let seeded = f.target(id, &["task", "seed"]);
    assert!(
        seeded.status.success(),
        "{}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    let path = data(&f, id);
    fs::write(path.join(".env"), "SECRET=do-not-copy").unwrap();
    let db = rusqlite::Connection::open(path.join("app.sqlite3")).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; INSERT INTO items VALUES ('in WAL');").unwrap();
    assert!(path.join("app.sqlite3-wal").exists());
    let saved = value(f.target(id, &["snapshot", "baseline"]));
    assert_eq!(saved["snapshot"]["name"], "baseline");
    let second = f.value(&[
        "create",
        "second",
        "--from",
        "baseline",
        "--up",
        "--no-share",
    ]);
    assert_eq!(second["state"], "ready");
    assert_eq!(second["restored_from"], "baseline");
    let second_id = second["workspace"]["id"].as_str().unwrap();
    value(f.target(second_id, &["down"]));
    let restored = data(&f, second_id);
    assert_eq!(
        fs::read_to_string(restored.join("uploads/fixture.txt")).unwrap(),
        "fixture"
    );
    assert!(!restored.join(".env").exists());
    let copied = rusqlite::Connection::open(restored.join("app.sqlite3")).unwrap();
    assert_eq!(
        copied
            .query_row("SELECT count(*) FROM items", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert!(
        !f.target(second_id, &["restore", "baseline"])
            .status
            .success()
    );
    assert!(!f.target(id, &["snapshot", "baseline"]).status.success());
    value(f.target(id, &["up", "--detach"]));
    assert!(
        !f.target(id, &["snapshot", "while-running"])
            .status
            .success()
    );
    assert_eq!(value(f.target(id, &["status"]))["state"], "ready");
}

fn git_output(path: &Path, args: &[&str]) -> String {
    let result = success(Command::new("git").arg("-C").arg(path).args(args));
    String::from_utf8(result.stdout).unwrap().trim().to_string()
}

#[test]
fn git_create_attaches_an_existing_or_new_branch_and_defaults_to_detached() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new(false);
    let head = git_output(&f.source, &["rev-parse", "HEAD"]);
    let branch = git_output(&f.source, &["branch", "--show-current"]);
    git_output(&f.source, &["branch", "topic/existing"]);
    let hooks = f.source.join("hooks");
    fs::create_dir(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    fs::write(&hook, "#!/bin/sh\nexit 77\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    git_output(
        &f.source,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );

    // Leave the earlier revision reachable through the local branch.
    git_output(
        &f.source,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "later",
        ],
    );
    let later = git_output(&f.source, &["rev-parse", "HEAD"]);

    for (args, expected, revision) in [
        (
            vec![
                "create",
                "new",
                "--new-branch",
                "topic/new",
                "--revision",
                "HEAD~1",
            ],
            Some("topic/new"),
            &head,
        ),
        (
            vec!["create", "existing", "--branch", "topic/existing"],
            Some("topic/existing"),
            &head,
        ),
        (
            vec!["create", "fresh", "--new-branch", "topic/fresh"],
            Some("topic/fresh"),
            &later,
        ),
        (
            vec!["create", "review", "--revision", "topic/existing"],
            None,
            &head,
        ),
        (vec!["create", "detached"], None, &later),
    ] {
        let made = f.value(&args);
        let root = Path::new(made["checkout"]["root"].as_str().unwrap());
        assert_eq!(made["checkout"]["source"], made["workspace"]["source"]);
        assert_eq!(made["checkout"]["source"], made["checkout"]["root"]);
        assert_eq!(made["checkout"]["branch"].as_str(), expected);
        assert_eq!(made["checkout"]["revision"], *revision);
        assert_eq!(
            git_output(root, &["branch", "--show-current"]),
            expected.unwrap_or_default()
        );
        assert_eq!(made["state"], "stopped");
    }
    assert_eq!(git_output(&f.source, &["branch", "--show-current"]), branch);
    assert_eq!(git_output(&f.source, &["rev-parse", "HEAD"]), later);
}

#[test]
fn git_branch_requests_never_reset_branches_or_guess_from_tags_or_remotes() {
    let f = Fixture::new(false);
    let current = git_output(&f.source, &["branch", "--show-current"]);
    git_output(&f.source, &["update-ref", "refs/tags/tagged", "HEAD"]);
    git_output(
        &f.source,
        &["update-ref", "refs/remotes/origin/other", "HEAD"],
    );
    let refs = git_output(&f.source, &["show-ref"]);
    for args in [
        vec!["--branch", &current],
        vec!["--branch", "tagged"],
        vec!["--branch", "other"],
        vec!["--branch", "origin/other"],
        vec!["--new-branch", &current],
        vec!["--new-branch", "bad..ref"],
        vec!["--new-branch", "@{-1}"],
        vec!["--new-branch=-B"],
        vec!["--new-branch", "fresh", "--revision", "missing"],
        vec!["--branch", "fresh", "--revision", "HEAD"],
        vec!["--branch", "fresh", "--new-branch", "another"],
    ] {
        let output = f.run(&[&["create", "trial"][..], &args].concat());
        assert!(!output.status.success(), "{args:?}");
        assert!(!f.source.parent().unwrap().join("source-trial").exists());
    }
    assert_eq!(git_output(&f.source, &["show-ref"]), refs);
    assert!(!f.state.join("registry.sqlite3").exists());
}

#[test]
fn git_branch_options_refuse_colocated_jj_workspaces() {
    let f = Fixture::new(true);
    for flag in ["--branch", "--new-branch"] {
        let output = f.run(&["create", "trial", flag, "feature"]);
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("without jj"),
            "{output:?}"
        );
        assert!(!f.source.parent().unwrap().join("source-trial").exists());
    }
}

#[test]
fn invalid_creation_inputs_have_no_checkout_or_process_effects() {
    let f = Fixture::new(false);
    for args in [
        vec!["create", "../escape"],
        vec!["create", "trial", "--revision", "missing-revision"],
        vec!["create", "trial", "--from", "missing-snapshot"],
    ] {
        let output = f.run(&args);
        assert!(!output.status.success(), "{args:?}");
        assert!(!f.source.parent().unwrap().join("source-trial").exists());
    }
    assert!(!f.state.join("proxy").exists());
}

#[test]
fn restore_detects_corruption_and_never_publishes_partial_data() {
    let f = Fixture::new(false);
    let first = f.value(&["create", "first"]);
    let id = first["workspace"]["id"].as_str().unwrap();
    assert!(f.target(id, &["task", "seed"]).status.success());
    let saved = value(f.target(id, &["snapshot", "baseline"]));
    let snapshot = PathBuf::from(saved["snapshot"]["path"].as_str().unwrap());
    fs::write(snapshot.join("data/uploads/fixture.txt"), "corrupted").unwrap();
    let second = f.value(&["create", "second"]);
    let second_id = second["workspace"]["id"].as_str().unwrap();
    let output = f.target(second_id, &["restore", "baseline"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("checksum mismatch"));
    assert!(!data(&f, second_id).exists());
    let manifest_path = snapshot.join("manifest.json");
    let mut metadata: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    metadata["entries"][0]["path"] = "../../outside".into();
    parcela::state::private::write_json(&manifest_path, &metadata).unwrap();
    assert!(
        !f.target(second_id, &["restore", "baseline"])
            .status
            .success()
    );
    assert!(!data(&f, second_id).exists());
    assert!(!f.state.join("outside").exists());
}

#[test]
fn snapshot_refuses_linked_files_secrets_and_raw_sqlite_in_file_directories() {
    use std::os::unix::fs::symlink;
    for kind in ["symlink", "hardlink", "secret", "sqlite"] {
        let f = Fixture::new(false);
        let made = f.value(&["create", "trial"]);
        let id = made["workspace"]["id"].as_str().unwrap();
        assert!(f.target(id, &["task", "seed"]).status.success());
        let path = data(&f, id);
        match kind {
            "symlink" => symlink(path.join("app.sqlite3"), path.join("uploads/link")).unwrap(),
            "hardlink" => fs::hard_link(
                path.join("uploads/fixture.txt"),
                path.join("uploads/second.txt"),
            )
            .unwrap(),
            "secret" => fs::write(path.join("uploads/.env.local"), "secret").unwrap(),
            "sqlite" => {
                fs::copy(path.join("app.sqlite3"), path.join("uploads/raw.db")).unwrap();
            }
            _ => unreachable!(),
        }
        let refused = f.target(id, &["snapshot", "unsafe"]);
        assert!(!refused.status.success(), "{kind}");
        assert!(!f.state.join("snapshots/sandbox/unsafe").exists());
        assert_eq!(
            fs::read_to_string(path.join("uploads/fixture.txt")).unwrap(),
            "fixture"
        );
    }
}

#[test]
fn data_policy_rejects_unsafe_or_overlapping_paths() {
    for path in [
        "../outside",
        "/absolute",
        ".",
        ".env",
        "uploads/.env.local",
        "master.key",
        "key.pem",
        "db.sqlite3-wal",
        "uploads//file",
    ] {
        let config = CONFIG.replace("files: [uploads]", &format!("files: [{path:?}]"));
        assert!(
            parcela::project::config::Manifest::parse(&config).is_err(),
            "{path}"
        );
    }
    for config in [
        CONFIG.replace("sqlite: [app.sqlite3]", "sqlite: [uploads/db.sqlite3]"),
        CONFIG.replace("files: [uploads]", "files: [uploads, uploads/nested]"),
    ] {
        assert!(parcela::project::config::Manifest::parse(&config).is_err());
    }
}

#[test]
fn host_config_places_new_checkouts_and_leases_ports_from_its_range() {
    let f = Fixture::new(false);
    let root = f.source.parent().unwrap();
    let config = root.join("config.yaml");
    let worktrees = root.join("worktrees");
    fs::write(
        &config,
        format!(
            "worktrees:\n  directory: {:?}\nports:\n  backend: 30500-30510\n",
            worktrees.display().to_string()
        ),
    )
    .unwrap();
    let with_config = |path: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_parcela"))
            .arg("--state-dir")
            .arg(&f.state)
            .arg("--path")
            .arg(path)
            .arg("--json")
            .env("PARCELA_NO_TRUST", "1")
            .env("PARCELA_CONFIG", &config)
            .args(args)
            .output()
            .unwrap()
    };
    let made = value(with_config(&f.source, &["create", "trial"]));
    assert_eq!(
        PathBuf::from(made["workspace"]["source"].as_str().unwrap()),
        worktrees.join("source-trial")
    );

    let mut manifest = fs::read_to_string(f.source.join("parcela.yaml")).unwrap();
    manifest.push_str("ports: [cache]\n");
    fs::write(f.source.join("parcela.yaml"), manifest).unwrap();
    value(with_config(&f.source, &["up", "--detach"]));
    let port = value(with_config(&f.source, &["context"]))["ports"]["cache"]
        .as_u64()
        .unwrap();
    value(with_config(&f.source, &["down"]));
    assert!((30500..=30510).contains(&port), "{port}");
}

/// The bug this guards: the proxy behind the dashboard's Restart kept the `PATH` of the shell
/// that started it, which named a Ruby the checkout had since moved off, and the prestart hook
/// ran under it. With `env.command`, hooks, services and tasks get what the checkout pins.
#[test]
fn env_command_gives_processes_the_tool_versions_the_checkout_pins() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new(false);
    let root = f.source.parent().unwrap();
    let executable = |path: &Path, text: &str| {
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    for version in ["1.0", "2.0"] {
        let bin = root.join("installs").join(version).join("bin");
        fs::create_dir_all(&bin).unwrap();
        executable(&bin.join("tool"), &format!("#!/bin/sh\necho {version}\n"));
    }
    executable(
        &root.join("manager"),
        &format!(
            "#!/bin/sh\nprintf '{{\"PATH\":\"%s:%s\",\"PARCELA_ENVIRONMENT_NAME\":\"wrong\"}}' \"{}/installs/$(cat .tool-version)/bin\" \"$PATH\"\n",
            root.display()
        ),
    );
    fs::write(f.source.join(".tool-version"), "2.0\n").unwrap();
    fs::write(
        f.source.join("parcela.yaml"),
        "version: 1\nproject: sandbox\nservices:\n  worker: {command: 'exec sleep 300'}\nhooks:\n  prestart: {command: 'echo \"$(tool) $PARCELA_ENVIRONMENT_NAME\" > hook.txt'}\ntasks:\n  which: {command: tool}\n",
    )
    .unwrap();
    let config = root.join("config.yaml");
    let stale = format!("{}/installs/1.0/bin:/usr/bin:/bin", root.display());
    let parcela = |config: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_parcela"))
            .arg("--state-dir")
            .arg(&f.state)
            .arg("--path")
            .arg(&f.source)
            .env("PARCELA_NO_TRUST", "1")
            .env("PARCELA_CONFIG", config)
            .env("PATH", &stale)
            .args(args)
            .output()
            .unwrap()
    };

    let hook = || fs::read_to_string(f.source.join("hook.txt")).unwrap();
    let up = |config: &Path| {
        let up = parcela(config, &["up", "--detach"]);
        assert!(
            up.status.success(),
            "{}",
            String::from_utf8_lossy(&up.stderr)
        );
    };
    let task = |config: &Path| {
        let task = parcela(config, &["task", "which"]);
        String::from_utf8_lossy(&task.stdout).trim().to_owned()
    };

    // Without it, processes inherit the stale PATH, as before.
    up(&config);
    assert_eq!(hook().trim(), "1.0 primary");
    assert_eq!(task(&config), "1.0");
    assert!(parcela(&config, &["down"]).status.success());

    fs::write(
        &config,
        format!(
            "env:\n  command: {:?}\n",
            root.join("manager").display().to_string()
        ),
    )
    .unwrap();
    up(&config);
    assert_eq!(
        hook().trim(),
        "2.0 primary",
        "the checkout's version, and Parcela's own variables win"
    );
    assert_eq!(task(&config), "2.0");
    assert!(parcela(&config, &["down"]).status.success());

    fs::write(&config, "env:\n  command: 'exit 7'\n").unwrap();
    let failed = parcela(&config, &["up", "--detach"]);
    assert!(!failed.status.success());
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("env.command `exit 7`"),
        "{}",
        String::from_utf8_lossy(&failed.stderr)
    );
    fs::remove_file(&config).unwrap();
    up(&config);
    assert!(parcela(&config, &["down"]).status.success());
}

#[test]
fn preview_lifetime_is_explicit_and_only_applies_to_previews() {
    let f = Fixture::new(true);
    for ttl in ["0s", "10", "1w", "18446744073709551615s"] {
        assert!(
            !f.run(&["create", "review", "--up", "--ttl", ttl])
                .status
                .success()
        );
    }
    assert!(!f.run(&["create", "review", "--ttl", "1h"]).status.success());
    assert!(!f.state.exists());
    let refused = f.run(&["up", "--primary", "--detach", "--ttl", "1h"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("preview"),
        "{refused:?}"
    );
    assert!(!f.state.exists());
    let created = f.value(&["create", "review", "--up", "--ttl", "1h"]);
    let id = created["workspace"]["id"].as_str().unwrap();
    let end = &created["live"]["expires_at_unix_ms"];
    assert!(end.is_u64());
    assert!(
        !f.target(id, &["up", "--detach", "--ttl", "30s"])
            .status
            .success()
    );
    assert!(
        !f.target(id, &["restart", "worker", "--ttl", "1d"])
            .status
            .success()
    );
    let status = value(f.target(id, &["status"]));
    assert_eq!(&status["live"]["expires_at_unix_ms"], end);
    assert_eq!(created["live"]["owner_pid"], status["live"]["owner_pid"]);
    let next = value(f.target(id, &["restart", "--detach"]));
    assert_eq!(&next["live"]["expires_at_unix_ms"], end);
    let renewed = value(f.target(id, &["restart", "--detach", "--ttl", "1d"]));
    assert!(renewed["live"]["expires_at_unix_ms"].as_u64().unwrap() > end.as_u64().unwrap());
}

#[test]
fn expiry_stops_a_preview_but_keeps_checkout_and_data() {
    use std::time::{Duration, Instant};
    let f = Fixture::new(true);
    let created = f.value(&["create", "review"]);
    let id = created["workspace"]["id"].as_str().unwrap();
    let launch = value(f.target(id, &["up", "--detach", "--ttl", "3s"]));
    let path = data(&f, id).join("keep");
    fs::write(&path, "retained").unwrap();
    let start = Instant::now();
    let workers = value(f.target(id, &["status"]));
    let pid = workers["processes"][0]["pid"].as_u64().unwrap() as u32;
    let worker = parcela::process::Identity::read(pid).unwrap().unwrap();
    loop {
        let status = value(f.target(id, &["status"]));
        if status["state"] == "stopped" {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(12),
            "preview still running"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        parcela::proxy::opens::now_unix_ms()
            >= u128::from(launch["live"]["expires_at_unix_ms"].as_u64().unwrap())
    );
    assert!(!worker.alive());
    assert!(
        Path::new(created["workspace"]["source"].as_str().unwrap())
            .join("parcela.yaml")
            .is_file()
    );
    assert_eq!(fs::read_to_string(path).unwrap(), "retained");
}

#[test]
fn recovery_preserves_a_timed_preview_and_login_never_restarts_it() {
    use parcela::process::{Identity, signal_verified};
    let f = Fixture::new(true);
    let launch = f.value(&["create", "review", "--up", "--ttl", "2m"]);
    let id = launch["workspace"]["id"].as_str().unwrap();
    let pid = launch["live"]["owner_pid"].as_u64().unwrap() as u32;
    let owner = Identity::read(pid).unwrap().unwrap();
    assert!(signal_verified(&owner, libc::SIGKILL, false).unwrap());
    for _ in 0..100 {
        if !owner.alive() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!owner.alive());
    assert_eq!(
        f.value(&["autostart", "run"])["environments"],
        serde_json::json!([])
    );
    let recovered = value(f.target(id, &["recover", "--detach"]));
    assert_eq!(
        recovered["live"]["expires_at_unix_ms"],
        launch["live"]["expires_at_unix_ms"]
    );
}

#[test]
fn create_up_reuses_the_preview_policy_for_new_and_registered_worktrees() {
    if parcela::process::on_path("caddy").is_none() {
        return;
    }
    let f = Fixture::new(true);
    fixtures::write_loopback(&f.source);
    fs::write(
        f.source.join("parcela.yaml"),
        "version: 1\nproject: shop\nservices:\n  web:\n    command: exec python3 loopback.py\n    http: {healthcheck: /}\n",
    ).unwrap();
    let config = f.state.with_file_name("config.yaml");
    let port = || std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let (https, domain) = (port(), port());
    fs::write(
        &config,
        format!("proxy: {{port: {}}}\nsharing: {{domains: [dev.test], domain_port: {}, pair_domains: true}}\n",
            https.local_addr().unwrap().port(), domain.local_addr().unwrap().port()),
    ).unwrap();
    drop((https, domain));
    let run = |args: &[&str]| {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_parcela"));
        for name in parcela::share::VARIABLES {
            cli.env_remove(name);
        }
        value(
            cli.current_dir(&f.source)
                .arg("--state-dir")
                .arg(&f.state)
                .arg("--json")
                .env("PARCELA_NO_TRUST", "1")
                .env("DO_NOT_TRACK", "1")
                .env_remove("PARCELA_HTTPS_PORT")
                .env("PARCELA_CONFIG", &config)
                .args(args)
                .output()
                .unwrap(),
        )
    };
    assert_eq!(run(&["sharing"])["role"], "primary");
    let local = run(&["create", "local", "--up"]);
    assert!(local["live"]["endpoints"]["web"]["shared"].is_null());
    let plan = run(&["--workspace", "local", "sharing"]);
    assert_eq!(plan["role"], "preview");
    assert_eq!(plan["domains"], serde_json::json!([]));
    run(&["config", "set", "sharing.previews", "true"]);
    let shared = run(&["create", "demo", "--up"]);
    assert_eq!(
        shared["live"]["endpoints"]["web"]["shared_kinds"]["https://demo-shop.dev.test"],
        "paired_domain"
    );
    run(&["down", "--all-projects"]);
    run(&["proxy", "stop"]);
}
