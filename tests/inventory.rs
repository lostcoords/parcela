use parcela::{
    project::config::Manifest,
    state::registry::{Registry, Role},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

mod common;

fn command(path: &Path, state: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_parcela"));
    command
        .arg("--path")
        .arg(path)
        .arg("--state-dir")
        .arg(state)
        .env_remove("PARCELA_HTTPS_PORT")
        .args(args);
    command
}
fn cli(path: &Path, state: &Path, args: &[&str]) -> Output {
    command(path, state, args).output().unwrap()
}
/// Human output, as printed on a terminal.
fn human(path: &Path, state: &Path, args: &[&str]) -> String {
    common::on_terminal(command(path, state, args)).1
}
fn json_of(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

struct Fixture {
    _t: TempDir,
    root: PathBuf,
    state: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let t = TempDir::new().unwrap();
        let root = t.path().canonicalize().unwrap();
        Self {
            state: root.join("state"),
            root,
            _t: t,
        }
    }
    /// Register a checkout with a short-form manifest; returns its source and environment ID.
    fn checkout(
        &self,
        project: &str,
        directory: &str,
        role: Role,
        label: &str,
    ) -> (PathBuf, String) {
        let path = self.root.join(directory);
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("parcela.yaml"),
            format!("version: 1\nproject: {project}\nservices:\n  web: {{command: bin/web, http: {{healthcheck: /}}}}\n  api: {{command: bin/api, http: {{subdomain: api, healthcheck: /}}}}\n"),
        )
        .unwrap();
        let manifest = Manifest::load(&path.join("parcela.yaml")).unwrap();
        let mut registry = Registry::open(&self.state, true).unwrap().unwrap();
        let id = registry.adopt(&manifest, &path, role, label).unwrap().id;
        (path, id)
    }
    fn running(&self, id: &str, port: u16) {
        let mut registry = Registry::open(&self.state, true).unwrap().unwrap();
        let workspace = registry
            .list(None)
            .unwrap()
            .into_iter()
            .find(|workspace| workspace.id == id)
            .unwrap();
        let url = format!("https://{}", workspace.hostname);
        registry
            .begin_session(
                &workspace,
                &uuid::Uuid::new_v4().to_string(),
                port,
                "up",
                &url,
            )
            .unwrap();
    }
    /// The runtime directory a run would have left, holding `bytes` of data.
    fn runtime(&self, id: &str, bytes: usize) -> PathBuf {
        let runtime = self.state.join("environments").join(id);
        parcela::state::private::write_bytes(&runtime.join("data/db.sqlite3"), &vec![1; bytes])
            .unwrap();
        runtime
    }
    fn ids(&self) -> Vec<String> {
        Registry::open(&self.state, false)
            .unwrap()
            .unwrap()
            .list(None)
            .unwrap()
            .into_iter()
            .map(|workspace| workspace.id)
            .collect()
    }
}

#[test]
fn ls_lists_every_project_in_one_table() {
    let f = Fixture::new();
    let (notes, _) = f.checkout("notes", "notes", Role::Primary, "primary");
    let (review, _) = f.checkout("notes", "notes-review", Role::Preview, "review");
    let (shop, _) = f.checkout("shop", "shop", Role::Primary, "primary");
    assert_eq!(
        human(&f.root, &f.state, &["ls"]),
        format!(
            "PROJECT  NAME     STATE    URL                                  PATH\n\
             notes    primary  stopped  https://notes.localhost:1443         {}\n\
             notes    review   stopped  https://review-notes.localhost:1443  {}\n\
             shop     primary  stopped  https://shop.localhost:1443          {}\n",
            notes.display(),
            review.display(),
            shop.display()
        )
    );
    let listed = json_of(&cli(&f.root, &f.state, &["ls"]));
    assert_eq!(listed["workspaces"].as_array().unwrap().len(), 3);
}

#[test]
fn status_distinguishes_unborn_git_branches_from_detached_heads() {
    let f = Fixture::new();
    let (path, _) = f.checkout("notes", "notes", Role::Primary, "primary");
    let initialized = Command::new("git")
        .arg("-C")
        .arg(&path)
        .args(["init", "--initial-branch", "feature/trial"])
        .output()
        .unwrap();
    assert!(initialized.status.success());
    for args in [&["status"][..], &["status", "--current"]] {
        let text = human(&path, &f.state, args);
        assert!(text.contains("feature/trial · no commits"), "{text}");
    }
}

#[test]
fn rm_forgets_a_stopped_environment_releases_its_hosts_and_keeps_files() {
    let f = Fixture::new();
    let (review, review_id) = f.checkout("notes", "notes-review", Role::Preview, "review");
    let (_, running_id) = f.checkout("notes", "notes", Role::Primary, "primary");
    f.running(&running_id, 47001);
    let refused = cli(&f.root.join("notes"), &f.state, &["rm"]);
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&refused.stderr),
        "parcela: notes is starting; stop it with `parcela down` before removing it\n"
    );
    let removed = json_of(&cli(&review, &f.state, &["rm"]));
    let runtime = f
        .state
        .canonicalize()
        .unwrap()
        .join("environments")
        .join(&review_id);
    assert_eq!(removed["skipped"], json!([]));
    assert_eq!(
        removed["forgotten"][0]["released_hostnames"],
        json!(["api-review-notes.localhost", "review-notes.localhost"])
    );
    assert_eq!(
        removed["forgotten"][0]["kept"],
        json!({"source": review, "runtime_dir": runtime})
    );
    assert_eq!(f.ids(), [running_id]);
    assert_eq!(
        fs::read_to_string(review.join("parcela.yaml")).unwrap(),
        "version: 1\nproject: notes\nservices:\n  web: {command: bin/web, http: {healthcheck: /}}\n  api: {command: bin/api, http: {subdomain: api, healthcheck: /}}\n"
    );
    // The released hostname can be reserved again by another checkout.
    let (_, again) = f.checkout("notes", "elsewhere", Role::Preview, "review");
    assert_ne!(again, review_id);
}

#[test]
fn rm_prune_forgets_only_stopped_registrations_whose_checkout_is_gone() {
    let f = Fixture::new();
    let (kept, kept_id) = f.checkout("notes", "notes", Role::Primary, "primary");
    let (gone, _) = f.checkout("notes", "gone", Role::Preview, "gone");
    let (live_gone, live_id) = f.checkout("notes", "live-gone", Role::Preview, "live");
    f.running(&live_id, 47002);
    fs::remove_dir_all(&gone).unwrap();
    fs::remove_dir_all(&live_gone).unwrap();
    let status = human(&kept, &f.state, &["status"]);
    assert!(
        status.contains(&format!("{} (missing)", gone.display())),
        "{status}"
    );
    let text = human(&kept, &f.state, &["rm", "--prune"]);
    let runtime = f.state.canonicalize().unwrap().join("environments");
    assert!(
        text.starts_with("✓ Forgot gone (notes); released api-gone-notes.localhost, gone-notes.localhost\n  data kept in "),
        "{text}"
    );
    assert!(text.contains(&runtime.display().to_string()));
    assert!(text.ends_with(
        "✗ Skipped live (notes): still running; stop it with `parcela down --workspace ID`\n"
    ));
    let mut ids = f.ids();
    ids.sort();
    let mut expected = vec![kept_id, live_id];
    expected.sort();
    assert_eq!(ids, expected);
}

#[test]
fn down_all_selects_running_environments_by_project_and_reports_each() {
    let f = Fixture::new();
    let (notes, _) = f.checkout("notes", "notes", Role::Primary, "primary");
    f.checkout("shop", "shop", Role::Primary, "primary");
    assert_eq!(
        json_of(&cli(&notes, &f.state, &["down", "--all-projects"])),
        json!({"environments": []})
    );
    assert_eq!(
        human(&notes, &f.state, &["down", "--all"]),
        "Nothing is running.\n"
    );
    let rejected = cli(
        &notes,
        &f.state,
        &[
            "down",
            "--all",
            "--workspace",
            &uuid::Uuid::new_v4().to_string(),
        ],
    );
    assert_eq!(rejected.status.code(), Some(2));
}

#[test]
fn status_overview_works_anywhere_and_explicit_selection_keeps_process_details() {
    let f = Fixture::new();
    let (notes, id) = f.checkout("notes", "notes", Role::Primary, "primary");
    let (review, _) = f.checkout("notes", "notes-review", Role::Preview, "review");
    f.checkout("shop", "shop", Role::Primary, "primary");
    let before = f.ids();
    let overview = json_of(&cli(&review, &f.state, &["status"]));
    assert_eq!(json_of(&cli(&review, &f.state, &["ls"])), overview);
    let rows = overview["workspaces"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["workspace"]["label"], "review");
    assert_eq!(rows[0]["current"], true);
    assert_eq!(rows[1]["workspace"]["project_id"], "notes");
    assert_eq!(rows[2]["workspace"]["project_id"], "shop");
    assert!(human(&review, &f.state, &["status"]).contains("review *"));
    assert_eq!(
        json_of(&cli(&f.root, &f.state, &["status"]))["workspaces"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let current = json_of(&cli(&notes, &f.state, &["status", "--current"]));
    assert_eq!(current["workspace"]["id"], id);
    assert_eq!(current["processes"], json!([]));
    assert_eq!(current["state"], "stopped");
    let selected = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--state-dir")
        .arg(&f.state)
        .args(["--workspace", &id, "status"])
        .output()
        .unwrap();
    assert_eq!(json_of(&selected)["workspace"]["id"], id);
    let bare = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .current_dir(&f.root)
        .arg("--state-dir")
        .arg(&f.state)
        .args(["-w", &id])
        .output()
        .unwrap();
    assert_eq!(json_of(&bare)["workspace"]["id"], id);
    assert_eq!(f.ids(), before);
}

#[test]
fn status_overview_does_not_create_state_or_register_unstarted_checkouts() {
    let f = Fixture::new();
    let empty = json_of(&cli(&f.root, &f.state, &["status"]));
    assert_eq!(empty["workspaces"], json!([]));
    assert!(!f.state.exists());
    let path = f.root.join("unstarted");
    fs::create_dir(&path).unwrap();
    fs::write(
        path.join("parcela.yaml"),
        "version: 1\nproject: fresh\nservices: {web: {command: unused, http: {healthcheck: /}}}\n",
    )
    .unwrap();
    let overview = json_of(&cli(&path, &f.state, &["status"]));
    assert_eq!(overview["unregistered"][0]["state"], "not started");
    assert_eq!(overview["unregistered"][0]["current"], true);
    assert!(!f.state.exists());
}

#[test]
fn dashboard_hostname_cannot_be_adopted_by_an_application() {
    let f = Fixture::new();
    let path = f.root.join("collision");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("parcela.yaml"), "version: 1\nproject: parcela-dashboard\nservices: {web: {command: unused, http: {healthcheck: /}}}\n").unwrap();
    let manifest = Manifest::load(&path.join("parcela.yaml")).unwrap();
    let mut registry = Registry::open(&f.state, true).unwrap().unwrap();
    let error = registry
        .adopt(&manifest, &path, Role::Primary, "primary")
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("reserved for the Parcela dashboard")
    );
    assert!(registry.list(None).unwrap().is_empty());
}

#[test]
fn rm_dry_run_checks_git_locally_without_refreshing_the_index() {
    let f = Fixture::new();
    let (root, _) = f.checkout("shop", "shop", Role::Primary, "primary");
    let git = |args: &[&str]| {
        let result = Command::new("git")
            .current_dir(&root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    let preview = || {
        let mut cmd = command(&root, &f.state, &["rm", "--dry-run"]);
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        cmd
    };
    let review = || json_of(&preview().output().unwrap())["planned"][0]["git"].clone();
    git(&["init", "-b", "main"]);
    git(&["add", "parcela.yaml"]);
    assert_eq!(review()["reason"], "no commits");
    git(&["commit", "-m", "initial"]);
    let clean = review();
    assert_eq!(clean["changed"], 0);
    assert_eq!(clean["untracked"], 0);
    assert_eq!(clean["reason"], "no upstream");
    assert!(clean["ahead"].is_null());

    git(&["remote", "add", "origin", "unavailable"]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&["branch", "--set-upstream-to=origin/main"]);
    assert_eq!(review()["ahead"], 0);
    git(&["commit", "--allow-empty", "-m", "local"]);
    git(&["config", "core.fsmonitor", "touch ran-monitor; true"]);
    git(&["config", "status.verbose", "true"]);
    git(&["config", "diff.demo.textconv", "touch ran-textconv; cat"]);
    fs::write(root.join(".git/info/attributes"), "* diff=demo\n").unwrap();
    fs::write(root.join("tracked"), "added").unwrap();
    git(&["-c", "core.fsmonitor=false", "add", "tracked"]);
    fs::write(root.join("tracked"), "edited again").unwrap();
    fs::write(root.join("other\n? path"), "content").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    assert_eq!(
        review(),
        json!({"state":"checked", "changed":1, "untracked":1, "ahead":1})
    );
    let text = common::on_terminal(preview()).1;
    assert!(
        text.contains("1 changed, 1 untracked, 1 ahead of local upstream ref"),
        "{text}"
    );
    assert!(!root.join("ran-monitor").exists());
    assert!(!root.join("ran-textconv").exists());
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    git(&["update-ref", "-d", "refs/remotes/origin/main"]);
    let gone = review();
    assert!(gone["ahead"].is_null());
    assert_eq!(gone["reason"], "upstream unavailable");
    git(&["-c", "core.fsmonitor=false", "switch", "--detach"]);
    assert_eq!(review()["reason"], "detached HEAD");
    let failed = preview().env("PATH", &f.root).output().unwrap();
    assert_eq!(json_of(&failed)["planned"][0]["git"]["state"], "unknown");
}

#[test]
fn rm_dry_run_reports_releases_cleanup_and_kept_paths_without_executing_them() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let (review, id) = f.checkout("notes", "notes-review", Role::Preview, "review");
    let runtime = f.runtime(&id, 1024);
    let file = review.join("parcela.yaml");
    let config = fs::read_to_string(&file).unwrap()
        + "  db: {compose: {file: compose.yml, services: [db]}}\nhooks:\n  teardown: {command: ': > hook-fired'}\n";
    fs::write(&file, &config).unwrap();
    let docker = f.root.join("docker");
    fs::write(&docker, "#!/bin/sh\n: > \"$0-fired\"\nexit 1\n").unwrap();
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
    let preview = |args: &[&str]| {
        let mut cmd = command(&review, &f.state, args);
        cmd.env("PATH", &f.root);
        cmd
    };
    let registry = f.state.join("registry.sqlite3");
    let original = fs::read(&registry).unwrap();
    let result = json_of(&preview(&["rm", "--dry-run"]).output().unwrap());
    assert_eq!(result["dry_run"], true);
    let row = &result["planned"][0];
    assert_eq!(row["workspace"]["id"], id);
    assert_eq!(
        row["release_hostnames"],
        json!(["api-review-notes.localhost", "review-notes.localhost"])
    );
    assert_eq!(row["manifest"], "checkout");
    assert_eq!(row["teardown"], true);
    assert_eq!(row["compose_down"], true);
    assert_eq!(
        row["kept"],
        json!({"source": review, "runtime_dir": runtime})
    );
    assert!(row["delete_if_present"].is_null());
    let result = json_of(&preview(&["rm", "--dry-run", "--data"]).output().unwrap());
    assert_eq!(result["planned"][0]["delete_if_present"], json!(runtime));
    assert_eq!(result["planned"][0]["kept"], json!({"source": review}));
    let text = common::on_terminal(preview(&["rm", "--dry-run", "--data"])).1;
    for phrase in [
        "Dry run",
        "hooks.teardown",
        "docker compose down",
        runtime.to_str().unwrap(),
        review.to_str().unwrap(),
    ] {
        assert!(text.contains(phrase), "{text}");
    }
    assert!(!text.contains("hook-fired"));
    assert!(!f.root.join("docker-fired").exists());
    assert!(!review.join("hook-fired").exists());
    assert_eq!(fs::read_to_string(file).unwrap(), config);
    assert_eq!(
        fs::read(runtime.join("data/db.sqlite3")).unwrap(),
        vec![1; 1024]
    );
    assert_eq!(fs::read(registry).unwrap(), original);
}

#[test]
fn rm_dry_run_prunes_only_missing_stopped_entries_and_reports_running_refusals() {
    let f = Fixture::new();
    let (present, _) = f.checkout("notes", "notes", Role::Primary, "primary");
    let (gone, id) = f.checkout("notes", "gone", Role::Preview, "gone");
    let (live, live_id) = f.checkout("notes", "live", Role::Preview, "live");
    let runtime = f.runtime(&id, 1024);
    let manifest = Manifest::parse(
        &(fs::read_to_string(gone.join("parcela.yaml")).unwrap()
            + "hooks:\n  teardown: {command: ': > hook-fired'}\n"),
    )
    .unwrap();
    parcela::state::private::write_json(&runtime.join("last-successful.json"), &manifest).unwrap();
    f.running(&live_id, 47005);
    fs::remove_dir_all(gone).unwrap();
    fs::remove_dir_all(live).unwrap();
    let result = json_of(&cli(
        &present,
        &f.state,
        &["rm", "--prune", "--dry-run", "--data"],
    ));
    assert_eq!(result["planned"].as_array().unwrap().len(), 1);
    let row = &result["planned"][0];
    assert_eq!(row["source_exists"], false);
    assert_eq!(row["git"]["state"], "unknown");
    assert_eq!(row["git"]["reason"], "missing checkout");
    assert_eq!(row["manifest"], "last_successful");
    assert_eq!(row["teardown"], true);
    assert_eq!(row["workspace"]["id"], id);
    assert_eq!(result["skipped"][0]["workspace"]["id"], live_id);
    assert!(runtime.is_dir());
    assert!(!runtime.join("hook-fired").exists());

    let refused = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--state-dir")
        .arg(&f.state)
        .args(["rm", "--dry-run", "--workspace", &live_id])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(report["planned"], json!([]));
    assert_eq!(report["skipped"][0]["workspace"]["id"], live_id);
    assert!(
        !cli(
            &present,
            &f.state,
            &["rm", "--dry-run", "--orphans", "--data"]
        )
        .status
        .success()
    );
    assert_eq!(f.ids().len(), 3);
}

#[test]
fn rm_data_deletes_the_runtime_directory_only_once_the_environment_is_forgotten() {
    let f = Fixture::new();
    let (review, review_id) = f.checkout("notes", "notes-review", Role::Preview, "review");
    let (notes, running_id) = f.checkout("notes", "notes", Role::Primary, "primary");
    let review_data = f.runtime(&review_id, 64 * 1024);
    let running_data = f.runtime(&running_id, 1024);
    f.running(&running_id, 47003);
    let refused = cli(&notes, &f.state, &["rm", "--data"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(running_data.is_dir());

    let removed = json_of(&cli(&review, &f.state, &["rm", "--data"]));
    let row = &removed["forgotten"][0];
    assert_eq!(row["kept"], json!({"source": review}));
    assert_eq!(row["deleted"]["runtime_dir"], json!(review_data));
    assert!(
        row["deleted"]["bytes"].as_u64().unwrap() >= 64 * 1024,
        "{row}"
    );
    assert!(!review_data.exists());
    assert!(review.join("parcela.yaml").is_file());
    assert_eq!(f.ids(), [running_id]);
    // Created but never started: there is no directory to delete.
    let (shop, _) = f.checkout("shop", "shop", Role::Primary, "primary");
    let removed = json_of(&cli(&shop, &f.state, &["rm", "--data"]));
    assert_eq!(removed["forgotten"][0]["deleted"], Value::Null);
    assert_eq!(removed["forgotten"][0]["kept"], json!({"source": shop}));
    assert!(human(&f.root, &f.state, &["rm", "--orphans"]).starts_with("No orphaned data in "));
}

#[test]
fn rm_prune_data_deletes_the_data_of_each_forgotten_environment() {
    let f = Fixture::new();
    let (kept, kept_id) = f.checkout("notes", "notes", Role::Primary, "primary");
    let (gone, gone_id) = f.checkout("notes", "gone", Role::Preview, "gone");
    let kept_data = f.runtime(&kept_id, 1024);
    let gone_data = f.runtime(&gone_id, 1024);
    fs::remove_dir_all(&gone).unwrap();
    let text = human(&kept, &f.state, &["rm", "--prune", "--data"]);
    assert!(
        text.starts_with("✓ Forgot gone (notes); released api-gone-notes.localhost, gone-notes.localhost\n  deleted "),
        "{text}"
    );
    assert!(
        text.contains(&format!("of data in {}", gone_data.display())),
        "{text}"
    );
    assert!(!gone_data.exists());
    assert!(kept_data.is_dir());
    assert_eq!(f.ids(), [kept_id]);
}

#[test]
fn rm_orphans_lists_unowned_data_and_deletes_it_only_with_data() {
    let f = Fixture::new();
    let (notes, owned_id) = f.checkout("notes", "notes", Role::Primary, "primary");
    let (review, review_id) = f.checkout("notes", "notes-review", Role::Preview, "review");
    let owned = f.runtime(&owned_id, 1024);
    let orphan = f.runtime(&review_id, 64 * 1024);
    parcela::state::private::write_json(
        &orphan.join("context.json"),
        &json!({"source": review, "environment": {"PARCELA_PROJECT_ID": "notes", "PARCELA_ROLE": "preview", "PARCELA_ENVIRONMENT_NAME": "review"}}),
    )
    .unwrap();
    json_of(&cli(&review, &f.state, &["rm"]));
    let unknown = f.runtime(&uuid::Uuid::new_v4().to_string(), 1024);

    let listed = json_of(&cli(&notes, &f.state, &["rm", "--orphans"]));
    let rows = listed["orphans"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{listed}");
    assert_eq!(rows[0]["id"], review_id);
    assert_eq!(rows[0]["path"], json!(orphan));
    assert_eq!(rows[0]["name"], "review");
    assert_eq!(rows[0]["source"], json!(review));
    assert_eq!(rows[1]["path"], json!(unknown));
    assert_eq!(rows[1]["project"], Value::Null);
    let text = human(&notes, &f.state, &["rm", "--orphans"]);
    assert!(
        text.starts_with(&format!(
            "2 data directories in {} no environment owns, ",
            f.state.join("environments").display()
        )),
        "{text}"
    );
    assert!(text.contains(&format!("  {review_id}  ")), "{text}");
    assert!(text.contains("just now  review (notes)  "), "{text}");
    assert!(
        text.ends_with("Delete them with parcela rm --orphans --data\n"),
        "{text}"
    );
    assert!(orphan.is_dir() && unknown.is_dir());

    let doctor = cli(
        &notes,
        &f.state,
        &["doctor", "--caddy", "/nonexistent/caddy"],
    );
    let report: Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert_eq!(report["orphaned_data"]["directories"], 2);
    assert!(
        report["notes"].as_array().unwrap().iter().any(|note| note
            .as_str()
            .unwrap()
            .starts_with("2 data directories no environment owns hold ")),
        "{report}"
    );

    let deleted = json_of(&cli(&notes, &f.state, &["rm", "--orphans", "--data"]));
    assert_eq!(deleted["deleted"].as_array().unwrap().len(), 2);
    assert_eq!(deleted["failed"], json!([]));
    assert!(!orphan.exists() && !unknown.exists());
    assert!(owned.join("data/db.sqlite3").is_file());
    assert_eq!(
        human(&notes, &f.state, &["rm", "--orphans"]),
        format!(
            "No orphaned data in {}.\n",
            f.state.join("environments").display()
        )
    );
    let report: Value = serde_json::from_slice(
        &cli(
            &notes,
            &f.state,
            &["doctor", "--caddy", "/nonexistent/caddy"],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(
        report["orphaned_data"],
        json!({"directories": 0, "bytes": 0})
    );
}

#[test]
fn rm_orphans_refuses_to_judge_ownership_without_a_registry() {
    let f = Fixture::new();
    let (_, id) = f.checkout("notes", "notes", Role::Primary, "primary");
    let runtime = f.runtime(&id, 1024);
    fs::remove_file(f.state.join("registry.sqlite3")).unwrap();
    let refused = cli(&f.root, &f.state, &["rm", "--orphans", "--data"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("registry is missing"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(runtime.is_dir());
}

#[test]
fn rm_never_runs_a_replacement_projects_cleanup() {
    let f = Fixture::new();
    let (review, id) = f.checkout("notes", "review", Role::Preview, "review");
    let file = review.join("parcela.yaml");
    let other = fs::read_to_string(&file)
        .unwrap()
        .replace("project: notes", "project: other")
        + "hooks:\n  teardown: {command: ': > hook-fired'}\n";
    fs::write(file, &other).unwrap();
    let manifest = Manifest::load(&review.join("parcela.yaml")).unwrap();
    assert!(manifest.hooks.teardown.is_some());
    let preview = json_of(&cli(&review, &f.state, &["rm", "--dry-run"]));
    assert_eq!(preview["planned"][0]["workspace"]["id"], id);
    assert_eq!(preview["planned"][0]["teardown"], false);
    let removed = json_of(&cli(&review, &f.state, &["rm"]));
    assert_eq!(removed["forgotten"].as_array().unwrap().len(), 1);
    assert!(!review.join("hook-fired").exists());
    assert_eq!(
        fs::read_to_string(review.join("parcela.yaml")).unwrap(),
        other
    );
}

#[test]
fn reconnect_keeps_the_moved_directory_and_rejects_same_project_path_reuse() {
    let f = Fixture::new();
    let (old, id) = f.checkout("notes", "before", Role::Preview, "review");
    let runtime = f.runtime(&id, 7);
    let moved = f.root.join("after");
    fs::rename(&old, &moved).unwrap();
    fs::create_dir(&old).unwrap();
    let config = fs::read_to_string(moved.join("parcela.yaml")).unwrap();
    let replacement = format!(
        "{config}hooks:\n  teardown: {{command: 'touch teardown'}}\ntasks:\n  run: {{command: 'touch ran'}}\n"
    );
    fs::write(old.join("parcela.yaml"), replacement).unwrap();
    let reconnect = ["register", "--reconnect", "review"];
    for args in [
        &["register"][..],
        &["task", "run"],
        &["up", "--detach", "--no-share"],
        &reconnect,
    ] {
        assert!(!cli(&old, &f.state, args).status.success(), "{args:?}");
    }
    assert!(!old.join("ran").exists());
    let plan = json_of(&cli(&old, &f.state, &["rm", "--dry-run"]));
    assert_eq!(plan["planned"][0]["teardown"], false);
    let status = json_of(&cli(&old, &f.state, &["status", "--current"]));
    assert_eq!(status["source_exists"], false);

    // Ordinary startup/registration must not create a second environment, even
    // if this checkout now has a different name.
    let plan = cli(&moved, &f.state, &["context"]);
    assert!(!plan.status.success());
    assert!(String::from_utf8_lossy(&plan.stderr).contains("--reconnect"));
    let duplicate = cli(&moved, &f.state, &["register", "--name", "other"]);
    assert!(!duplicate.status.success());
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("--reconnect"));
    assert_eq!(f.ids(), std::slice::from_ref(&id));
    fs::write(
        moved.join("parcela.yaml"),
        config.replace("project: notes", "project: other"),
    )
    .unwrap();
    assert!(!cli(&moved, &f.state, &reconnect).status.success());
    fs::write(moved.join("parcela.yaml"), config).unwrap();

    let lock = parcela::state::private::Lock::acquire(&runtime.join("task.lock")).unwrap();
    assert!(!cli(&moved, &f.state, &reconnect).status.success());
    drop(lock);
    let result = cli(&moved, &f.state, &reconnect);
    if fs::metadata(&moved).unwrap().created().is_err() {
        assert!(!result.status.success());
        return;
    }
    let new = json_of(&result);
    assert_eq!(new["source"], json!(moved));
    assert_eq!(new["id"], id);
    assert_eq!(new["hostname"], status["workspace"]["hostname"]);
    assert_eq!(
        fs::read(runtime.join("data/db.sqlite3")).unwrap(),
        vec![1; 7]
    );
    assert_eq!(json_of(&cli(&moved, &f.state, &["register"])), new);
    assert!(!old.join("teardown").exists());
}

#[test]
fn reconnect_requires_a_stopped_session_even_when_the_checkout_is_gone() {
    let f = Fixture::new();
    let (old, id) = f.checkout("notes", "old", Role::Preview, "test");
    f.running(&id, 25436);
    let moved = f.root.join("new");
    fs::rename(&old, &moved).unwrap();
    let result = cli(&moved, &f.state, &["register", "--reconnect", &id]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("stop this environment"));
    assert_eq!(
        Registry::open(&f.state, false)
            .unwrap()
            .unwrap()
            .list(None)
            .unwrap()[0]
            .source,
        old
    );
}

#[test]
fn old_registrations_can_be_pinned_before_moving_without_a_database_upgrade() {
    let f = Fixture::new();
    let (path, id) = f.checkout("notes", "original", Role::Preview, "review");
    let db = rusqlite::Connection::open(f.state.join("registry.sqlite3")).unwrap();
    db.execute("DROP TABLE checkout_identities", []).unwrap();
    assert_eq!(
        json_of(&cli(&path, &f.state, &["status", "--current"]))["source_exists"],
        true
    );
    assert!(!db.table_exists(None, "checkout_identities").unwrap());
    let moved = f.root.join("new");
    fs::rename(&path, &moved).unwrap();
    let result = cli(&moved, &f.state, &["register", "--reconnect", &id]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("predates"));
    fs::rename(&moved, &path).unwrap();
    assert_eq!(json_of(&cli(&path, &f.state, &["register"]))["id"], id);
    let bound: String = db
        .query_row(
            "SELECT environment_id FROM checkout_identities",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(bound, id);
}

#[test]
fn selected_checkout_cannot_redirect_tasks_to_another_registration() {
    let f = Fixture::new();
    let (original, id) = f.checkout("notes", "original", Role::Preview, "review");
    let (other, _) = f.checkout("notes", "other", Role::Primary, "main");
    let file = other.join("parcela.yaml");
    fs::write(
        &file,
        fs::read_to_string(&file).unwrap() + "tasks:\n  mark: {command: 'touch marker'}\n",
    )
    .unwrap();
    fs::rename(&original, f.root.join("moved")).unwrap();
    std::os::unix::fs::symlink(&other, &original).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--state-dir")
        .arg(&f.state)
        .args(["-w", &id, "task", "mark"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("redirected"));
    assert!(!other.join("marker").exists());
}

#[test]
fn idle_review_is_read_only_and_never_permits_bulk_shutdown() {
    let f = Fixture::new();
    for (age, seconds) in [("15m", 900), ("2h", 7200), ("1d", 86400)] {
        let review = json_of(&cli(&f.root, &f.state, &["status", "--idle", age]));
        assert_eq!(
            review,
            json!({"threshold_seconds":seconds,"skipped":[],"candidates":[]})
        );
    }
    assert!(!f.state.exists());
    for age in [
        "0m",
        "90",
        "0.5h",
        "-3h",
        "2w",
        "3💡",
        "18446744073709551615d",
    ] {
        assert!(
            !cli(&f.root, &f.state, &["status", "--idle", age])
                .status
                .success()
        );
    }
    let (path, id) = f.checkout("notes", "preview", Role::Preview, "test");
    f.running(&id, 25438);
    for args in [
        vec!["down", "--idle", "30m"],
        vec!["stop", "--idle", "30m", "--all"],
        vec!["down", "--all-projects", "--idle", "30m"],
        vec!["status", "--idle", "30m", "--current"],
    ] {
        assert!(!cli(&path, &f.state, &args).status.success());
    }
    let review = json_of(&cli(&path, &f.state, &["status", "--idle", "1d"]));
    assert_eq!(review["candidates"], json!([]));
    assert_eq!(review["skipped"][0]["workspace"]["id"], id);
    assert!(!f.state.join("environments").exists());
}
