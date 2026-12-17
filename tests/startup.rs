use parcela::state::registry::{Registry, Role};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;

const MANIFEST: &str =
    "version: 1\nproject: demo\nservices: {web: {command: echo unused, http: {healthcheck: /}}}\n";

fn source(path: &Path) {
    fs::create_dir_all(path).unwrap();
    fs::write(path.join("parcela.yaml"), MANIFEST).unwrap();
}
fn cli(path: &Path, state: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--path")
        .arg(path)
        .arg("--state-dir")
        .arg(state)
        .env("PARCELA_CONFIG", state.with_file_name("config.yaml"))
        .args(args)
        .output()
        .unwrap()
}
fn register(path: &Path, state: &Path, flags: &[&str]) -> serde_json::Value {
    let mut args = vec!["--json", "register"];
    args.extend_from_slice(flags);
    let result = cli(path, state, &args);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}
fn registered(state: &Path) -> Vec<parcela::state::registry::Workspace> {
    Registry::open(state, false)
        .unwrap()
        .map_or_else(Vec::new, |r| r.list(None).unwrap())
}
fn jj(path: &Path, args: &[&str]) {
    let result = Command::new("jj")
        .current_dir(path)
        .args(["--config", "signing.behavior=\"drop\""])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
#[test]
fn register_reserves_names_without_running_the_project_or_allocating_ports() {
    let t = TempDir::new().unwrap();
    let path = t.path().join("project");
    source(&path);
    let state = t.path().join("state");
    let manifest = format!("{MANIFEST}hooks:\n  setup: {{command: touch setup-ran}}\n");
    fs::write(path.join("parcela.yaml"), &manifest).unwrap();
    let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = occupied.local_addr().unwrap().port();
    fs::write(
        t.path().join("config.yaml"),
        format!("ports:\n  backend: {port}-{port}\nenv:\n  command: 'touch tools-ran; exit 9'\n"),
    )
    .unwrap();
    let first = register(&path, &state, &[]);
    assert_eq!(first["role"], "primary");
    assert_eq!(first["hostname"], "demo.localhost");
    assert_eq!(register(&path, &state, &[])["id"], first["id"]);
    let registry = Registry::open(&state, false).unwrap().unwrap();
    let rows = registry.list(None).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(first["id"], rows[0].id);
    assert_eq!(
        registry.hosts(&rows[0].id).unwrap()["web"],
        "demo.localhost"
    );
    assert!(registry.sessions().unwrap().is_empty());
    assert!(!registry.runtime_path(&rows[0]).exists());
    assert!(!state.join("proxy").exists());
    assert!(!path.join("tools-ran").exists());
    assert!(!path.join("setup-ran").exists());
    assert_eq!(
        fs::read_to_string(path.join("parcela.yaml")).unwrap(),
        manifest
    );
}
#[test]
fn named_preview_is_persisted_and_cannot_be_implicitly_renamed() {
    let t = TempDir::new().unwrap();
    let path = t.path().join("project");
    source(&path);
    let state = t.path().join("state");
    register(&path, &state, &["--name", "review"]);
    let rows = registered(&state);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].role, Role::Preview);
    assert_eq!(rows[0].hostname, "review-demo.localhost");
    let id = rows[0].id.clone();
    register(&path, &state, &[]);
    assert!(
        !cli(&path, &state, &["register", "--name", "other"])
            .status
            .success()
    );
    let rows = registered(&state);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].label, "review");
    assert!(
        !cli(&path, &state, &["register", "--primary"])
            .status
            .success()
    );
    assert_eq!(registered(&state)[0].role, Role::Preview);
}
#[test]
fn invalid_explicit_name_does_not_create_registry_state() {
    let t = TempDir::new().unwrap();
    let path = t.path().join("project");
    source(&path);
    for name in ["../escape", "Upper", "", "a.b"] {
        let state = t.path().join("state");
        assert!(
            !cli(&path, &state, &["register", "--name", name])
                .status
                .success()
        );
        assert!(!state.exists());
    }
}
#[test]
fn preview_name_collision_preserves_both_sources_and_existing_identity() {
    let t = TempDir::new().unwrap();
    let a = t.path().join("a");
    let b = t.path().join("b");
    source(&a);
    source(&b);
    let state = t.path().join("state");
    register(&a, &state, &["--name", "review"]);
    let rows = registered(&state);
    assert_eq!(rows.len(), 1);
    let id = rows[0].id.clone();
    assert!(
        !cli(&b, &state, &["register", "--name", "review"])
            .status
            .success()
    );
    let rows = registered(&state);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].source, a.canonicalize().unwrap());
}
#[test]
fn first_jj_linked_registration_is_preview_and_main_stays_available() {
    let t = TempDir::new().unwrap();
    let main = t.path().join("main");
    source(&main);
    jj(&main, &["git", "init"]);
    let preview = t.path().join("linked");
    jj(
        &main,
        &[
            "workspace",
            "add",
            "--name",
            "Review_Test",
            "-r",
            "@",
            preview.to_str().unwrap(),
        ],
    );
    let state = t.path().join("state");
    register(&preview, &state, &[]);
    let rows = registered(&state);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].role, Role::Preview);
    assert_eq!(rows[0].hostname, "review-test-demo.localhost");
    let id = rows[0].id.clone();
    jj(&preview, &["workspace", "rename", "renamed"]);
    register(&preview, &state, &[]);
    assert_eq!(registered(&state)[0].id, id);
    register(&main, &state, &[]);
    let rows = registered(&state);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.iter().filter(|w| w.role == Role::Primary).count(), 1);
}
#[test]
fn run_uses_the_same_named_registration_path() {
    let t = TempDir::new().unwrap();
    let path = t.path().join("project");
    source(&path);
    let state = t.path().join("state");
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    // A literal command is only found at launch, after `run` has started the shared proxy.
    let result = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--path")
        .arg(&path)
        .arg("--state-dir")
        .arg(&state)
        .env("PARCELA_HTTPS_PORT", port.to_string())
        .args([
            "run",
            "--name",
            "command-review",
            "--",
            "/nonexistent/parcela-test-command",
        ])
        .output()
        .unwrap();
    cli(&path, &state, &["proxy", "stop"]);
    assert!(!result.status.success());
    let rows = registered(&state);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].hostname, "command-review-demo.localhost");
}

fn git(path: &Path, args: &[&str]) {
    assert!(!path.join(".jj").exists());
    let result = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
#[test]
fn first_detached_git_worktree_registration_is_not_promoted_to_primary() {
    let t = TempDir::new().unwrap();
    let main = t.path().join("main");
    source(&main);
    git(&main, &["init", "--initial-branch", "main"]);
    git(
        &main,
        &[
            "-c",
            "user.name=Parcela Tests",
            "-c",
            "user.email=tests@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ],
    );
    let preview = t.path().join("review copy");
    git(
        &main,
        &["worktree", "add", "--detach", preview.to_str().unwrap()],
    );
    source(&preview);
    let state = t.path().join("state");
    register(&preview, &state, &[]);
    let rows = registered(&state);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].role, Role::Preview);
    assert_eq!(rows[0].hostname, "review-copy-demo.localhost");
    let status = |path: &Path, args: &[&str]| -> serde_json::Value {
        let result = cli(path, &state, args);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice(&result.stdout).unwrap()
    };
    let detail = status(&preview, &["status", "--current"]);
    assert!(detail["git"]["branch"].is_null());
    assert!(matches!(
        detail["git"]["head"].as_str().unwrap().len(),
        40 | 64
    ));
    let overview = status(&preview, &["status"]);
    assert_eq!(overview["workspaces"][0]["git"], detail["git"]);
    let main_git = &overview["unregistered"][0]["git"];
    assert_eq!(main_git["branch"], "main");
    assert_eq!(main_git["head"], detail["git"]["head"]);
    register(&main, &state, &[]);
    assert_eq!(registered(&state).len(), 2);
    git(&main, &["branch", "-m", "feature/auth"]);
    let outside = status(t.path(), &["status"]);
    let primary = outside["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["workspace"]["role"] == "primary")
        .unwrap();
    assert_eq!(primary["git"]["branch"], "feature/auth");
    assert_eq!(primary["git"]["head"], main_git["head"]);
    assert_eq!(primary["workspace"]["hostname"], "demo.localhost");
}
#[test]
fn git_context_never_runs_worktree_filters_or_refreshes_the_index() {
    let t = TempDir::new().unwrap();
    let main = t.path().join("main");
    let state = t.path().join("state");
    source(&main);
    git(&main, &["init", "--initial-branch", "main"]);
    register(&main, &state, &[]);
    git(&main, &["add", "parcela.yaml"]);
    git(
        &main,
        &["config", "filter.demo.clean", "touch ran-filter && cat"],
    );
    git(
        &main,
        &["config", "core.fsmonitor", "touch ran-monitor; true"],
    );
    fs::write(main.join(".gitattributes"), "parcela.yaml filter=demo\n").unwrap();
    fs::write(main.join("parcela.yaml"), format!("{MANIFEST}# edited\n")).unwrap();
    let index = fs::read(main.join(".git/index")).unwrap();
    for args in [&["status"][..], &["status", "--current"]] {
        let output = cli(&main, &state, args);
        assert!(output.status.success());
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let row = if args.len() == 1 {
            &result["workspaces"][0]
        } else {
            &result
        };
        assert_eq!(row["git"]["branch"], "main");
        assert!(!main.join("ran-filter").exists());
        assert!(!main.join("ran-monitor").exists());
        assert_eq!(fs::read(main.join(".git/index")).unwrap(), index);
    }
    let output = cli(&main, &state, &["rm", "--dry-run"]);
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let review = &result["planned"][0]["git"];
    assert_eq!(review["state"], "unknown");
    assert_eq!(review["reason"], "Git filters configured");
    assert!(!main.join("ran-filter").exists());
    assert!(!main.join("ran-monitor").exists());
    assert_eq!(fs::read(main.join(".git/index")).unwrap(), index);
}

#[test]
fn conflicting_primary_never_replaces_the_existing_owner() {
    let t = TempDir::new().unwrap();
    let a = t.path().join("a");
    let b = t.path().join("b");
    source(&a);
    source(&b);
    let state = t.path().join("state");
    register(&a, &state, &[]);
    let id = registered(&state)[0].id.clone();
    assert!(!cli(&b, &state, &["register"]).status.success());
    assert_eq!(registered(&state).len(), 1);
    assert_eq!(registered(&state)[0].id, id);
    register(&b, &state, &["--name", "other"]);
    assert_eq!(registered(&state).len(), 2);
}
#[test]
fn primary_override_is_explicit_and_inspection_never_registers() {
    let t = TempDir::new().unwrap();
    let main = t.path().join("main");
    source(&main);
    jj(&main, &["git", "init"]);
    let linked = t.path().join("linked");
    jj(
        &main,
        &[
            "workspace",
            "add",
            "--name",
            "review",
            "-r",
            "@",
            linked.to_str().unwrap(),
        ],
    );
    let state = t.path().join("state");
    for args in [
        vec!["ls"],
        vec!["status", "--current"],
        vec!["context"],
        vec!["url"],
    ] {
        cli(&linked, &state, &args);
        assert!(!state.exists());
    }
    register(&linked, &state, &["--primary"]);
    assert_eq!(registered(&state)[0].role, Role::Primary);
}

#[test]
fn discovery_finds_a_nested_app_in_its_sibling_without_following_symlinks() {
    let t = TempDir::new().unwrap();
    let root = t.path().canonicalize().unwrap();
    let main = root.join("main");
    let app = main.join("apps/web");
    source(&app);
    git(&main, &["init", "--initial-branch", "main"]);
    git(&main, &["add", "."]);
    git(
        &main,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-m",
            "app",
        ],
    );
    let state = root.join("state");
    let created = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .env("GIT_DIR", root.join("foreign.git"))
        .env("GIT_INDEX_FILE", root.join("foreign-index"))
        .env("PARCELA_CONFIG", root.join("config.yaml"))
        .arg("--state-dir")
        .arg(&state)
        .arg("-C")
        .arg(&app)
        .args(["create", "signup", "--new-branch", "feature/signup"])
        .output()
        .unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    assert!(!root.join("foreign-index").exists());
    let nested = root.join("main-signup/apps/web");
    let inventory = || {
        let output = cli(&nested, &state, &["--json", "status"]);
        assert!(output.status.success());
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let rows = inventory();
    assert_eq!(rows["workspaces"][0]["git"]["branch"], "feature/signup");
    assert_eq!(
        rows["unregistered"][0]["workspace"]["source"],
        app.to_str().unwrap()
    );
    assert_eq!(rows["unregistered"][0]["git"]["branch"], "main");
    let outside = root.join("outside");
    fs::rename(&app, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &app).unwrap();
    assert_eq!(inventory()["unregistered"], serde_json::json!([]));
    git(&main, &["add", "apps/web"]);
    git(
        &main,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-m",
            "redirect",
        ],
    );
    let refused = cli(
        &nested,
        &state,
        &[
            "create",
            "redirect",
            "--revision",
            "main",
            "--up",
            "--no-share",
        ],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("checkout retained at"));
    assert_eq!(registered(&state).len(), 1);
}

#[test]
fn automatic_preview_labels_avoid_colliding_services_even_when_two_register_together() {
    let t = TempDir::new().unwrap();
    let main = t.path().join("main");
    source(&main);
    jj(&main, &["git", "init"]);
    let state = t.path().join("state");
    // The api of the first candidate would collide with the default host
    // of a different, explicitly named checkout.
    let blocker = t.path().join("blocker");
    source(&blocker);
    register(&blocker, &state, &["--name", "api-review-test"]);
    let preview = |name: &str| {
        let path = t.path().join(name);
        jj(
            &main,
            &[
                "workspace",
                "add",
                "--name",
                name,
                "-r",
                "@",
                path.to_str().unwrap(),
            ],
        );
        fs::write(path.join("parcela.yaml"), "version: 1\nproject: demo\nservices:\n  web: {command: echo web, http: {healthcheck: /}}\n  api: {command: echo api, http: {subdomain: api, healthcheck: /}}\n").unwrap();
        path
    };
    let a = preview("review-test");
    let b = preview("Review_Test");
    let context = cli(&a, &state, &["context"]);
    let plan: serde_json::Value = serde_json::from_slice(&context.stdout).unwrap();
    assert_eq!(plan["workspace"]["label"], "review-test-2");
    assert_eq!(registered(&state).len(), 1);
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| register(&a, &state, &[]));
        let second = register(&b, &state, &[]);
        (first.join().unwrap(), second)
    });
    let mut labels = [
        first["label"].as_str().unwrap(),
        second["label"].as_str().unwrap(),
    ];
    labels.sort();
    assert_eq!(labels, ["review-test-2", "review-test-3"]);
    assert_eq!(register(&a, &state, &[])["id"], first["id"]);
    assert_eq!(register(&b, &state, &[])["id"], second["id"]);
}
