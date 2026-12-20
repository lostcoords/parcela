use super::*;
use crate::machine::account::{Target, catalog::Catalog};
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    process::Command,
    sync::Barrier,
};
use tempfile::TempDir;

fn write(command: &str) -> Init {
    Init {
        command: Some(command.into()),
        write: true,
        ..Init::default()
    }
}

#[test]
fn preview_does_not_guess_the_stack_write_files_or_run_commands() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("Shop Demo");
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("package.json"),
        r#"{"scripts":{"dev":"touch ran"}}"#,
    )
    .unwrap();
    let preview = init(&dir, Init::default()).unwrap();
    assert_eq!(preview["project"], "shop-demo");
    assert_eq!(preview["written"], false);
    assert_eq!(preview["example"], true);
    let manifest = Manifest::parse_native(preview["yaml"].as_str().unwrap()).unwrap();
    assert_eq!(manifest.processes["web"].command, EXAMPLE);
    let prompt = init(
        &dir,
        Init {
            prompt: true,
            ..Init::default()
        },
    )
    .unwrap();
    assert_eq!(prompt, preview["prompt"]);
    for field in [
        "127.0.0.1",
        "$PORT",
        "http.healthcheck",
        "$PARCELA_DATA_DIR",
        "parcela init --inputs",
        "--write",
        "parcela up",
        "parcela status --wait",
    ] {
        assert!(prompt.as_str().unwrap().contains(field));
    }
    for invalid in [
        Init {
            write: true,
            ..Init::default()
        },
        Init {
            name: Some("../other".into()),
            ..write("serve")
        },
        write("  "),
    ] {
        assert!(init(&dir, invalid).is_err());
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn preview_matches_atomic_write_even_for_yaml_metacharacters() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().canonicalize().unwrap();
    let command = "echo 'http: server' # comment\nexec ./dev --port \"$PORT\"";
    let args = || Init {
        name: Some("true".into()),
        ..write(command)
    };
    let preview = init(
        &dir,
        Init {
            write: false,
            ..args()
        },
    )
    .unwrap();
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    let written = init(&dir, args()).unwrap();
    let file = dir.join("parcela.yaml");
    assert_eq!(written["path"], json!(file));
    assert_eq!(written["written"], true);
    let yaml = fs::read_to_string(&file).unwrap();
    assert_eq!(preview["yaml"], yaml);
    let manifest = Manifest::parse_native(&yaml).unwrap();
    assert_eq!(manifest.project.name, "true");
    assert_eq!(manifest.processes["web"].command, command);
    assert!(manifest.hooks.iter().next().is_none());
    assert!(init(&dir, write("replacement")).is_err());
    assert_eq!(preview["yaml"], fs::read_to_string(&file).unwrap());
}

#[test]
fn review_existing_project_is_offline_and_hides_environment_values() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let nested = root.join("child");
    fs::create_dir(&nested)?;
    let file = root.join("parcela.yaml");
    let source = r#"version: 1
project: shop
ports: [cache]
env: { TOKEN: private-value }
data: { files: [uploads], sqlite: [store.sqlite] }
services:
  front:
    command: 'touch should-not-run "$PORT"'
    working_dir: child
    http: {healthcheck: /check}
    env: { API_KEY: service-secret }
    depends_on: [jobs]
  jobs:
    command: bin/jobs
    healthcheck: bin/probe
    stop: bin/stop
hooks:
  setup: {command: touch setup-ran, depends_on: [jobs]}
  prestart: {command: bin/prepare}
  teardown: {command: bin/clean}
"#;
    fs::write(&file, source)?;
    let review = init(&nested, Init::default())?;
    assert_eq!(review["path"], json!(file));
    assert_eq!(review["written"], false);
    assert_eq!(
        review["plan"],
        plan::commands(&Manifest::parse_native(source)?)
    );
    assert!(review.get("yaml").is_none());
    let summary = crate::machine::cli::review_text(&review);
    for term in ["private-value", "service-secret"] {
        assert!(!summary.contains(term) && !review.to_string().contains(term));
    }
    for term in [
        "TOKEN",
        "API_KEY",
        "cache",
        "front · HTTP · default",
        "jobs · worker",
        "child",
        "Requires  jobs",
        "GET /check returns 2xx",
        "bin/probe",
        "bin/stop",
        "uploads",
        "store.sqlite",
        "once for fresh data",
        "each start",
        "separate approval",
        "bin/clean",
        "parcela init --inputs",
        "parcela up",
        r#""$PORT""#,
    ] {
        assert!(summary.contains(term), "{term} missing in {summary}");
    }
    assert!(init(&root, write("replacement")).is_err());
    assert_eq!(fs::read_to_string(&file)?, source);
    assert_eq!(fs::read_dir(&root)?.count(), 2);
    assert_eq!(fs::read_dir(&nested)?.count(), 0);
    fs::write(&file, format!("{source}\nsharing: {{}}"))?;
    assert!(init(&nested, Init::default()).is_err());
    fs::create_dir(nested.join(".git"))?;
    let preview = init(&nested, Init::default())?;
    assert_eq!(preview["example"], true);
    assert_eq!(preview["path"], json!(nested.join("parcela.yaml")));
    Ok(())
}

#[test]
fn review_escapes_terminal_controls_in_all_declared_commands() {
    let review = json!({"project": "demo", "path": "/tmp/\n", "plan": {
        "services": [{"name":"web", "role":"http", "command":"echo \\n\n\u{1b}[2J\r\u{202e}"}]
    }});
    let summary = crate::machine::cli::review_text(&review);
    assert!(!summary.contains(['\u{1b}', '\r', '\u{202e}']));
    assert!(summary.contains(r"echo \\n\n"));
}

#[test]
fn dangling_symlinks_and_concurrent_writers_never_get_overwritten() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("parcela.yaml");
    symlink("missing", &file).unwrap();
    assert!(init(root.path(), write("replacement")).is_err());
    assert!(file.is_symlink());
    assert!(!root.path().join("missing").exists());
    fs::remove_file(&file).unwrap();
    let barrier = Barrier::new(2);
    let results = std::thread::scope(|scope| {
        ["serve-a", "serve-b"]
            .map(|command| {
                let (root, barrier) = (&root, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    init(root.path(), write(command))
                })
            })
            .map(|thread| thread.join().unwrap())
    });
    let mut winners = results.into_iter().flatten();
    assert_eq!(
        winners.next().unwrap()["yaml"],
        fs::read_to_string(file).unwrap()
    );
    assert!(winners.next().is_none());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

struct Repo {
    _tmp: TempDir,
    root: PathBuf,
    project: PathBuf,
}

impl Repo {
    fn new(jj: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("mono");
        let project = root.join("apps/web");
        let repo = Self {
            _tmp: tmp,
            root,
            project,
        };
        fs::create_dir_all(&repo.project).unwrap();
        if jj {
            repo.run("jj", &["git", "init", "--colocate"]);
        } else {
            repo.run("git", &["init"]);
        }
        init(&repo.project, write("touch service-ran")).unwrap();
        fs::create_dir(repo.project.join("src")).unwrap();
        fs::write(repo.project.join("src/readme"), "original").unwrap();
        if jj {
            repo.run("jj", &["describe", "-m", "fixture"]);
        } else {
            fs::write(
                repo.root.join(".gitattributes"),
                "apps/web/src/readme filter=fixture\n",
            )
            .unwrap();
            repo.run("git", &["add", "."]);
            repo.commit("fixture");
        }
        repo
    }

    fn commit(&self, message: &str) {
        self.run(
            "git",
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "-a",
                "-m",
                message,
            ],
        );
    }

    fn run(&self, tool: &str, args: &[&str]) -> String {
        let home = self._tmp.path();
        let mut command = Command::new(tool);
        command
            .current_dir(&self.root)
            .args(args)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("JJ_USER", "Fixture")
            .env("JJ_EMAIL", "fixture@example.invalid")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
        ] {
            command.env_remove(key);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{tool} {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn destination(&self, name: &str) -> PathBuf {
        self.root.with_file_name(format!("mono-{name}"))
    }

    fn create(&self, name: &str) -> Result<Value> {
        Ok(create(
            &self.project.join("src"),
            Create { name: name.into() },
            &[],
            None,
        )?
        .report())
    }
}

#[test]
fn dashboard_git_review_pins_the_commit_and_never_runs_hooks_or_filters() -> Result<()> {
    let repo = Repo::new(false);
    repo.run(
        "git",
        &["config", "filter.fixture.smudge", "touch filter-ran && cat"],
    );
    let hook = repo.root.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap())?;
    fs::write(&hook, "#!/bin/sh\ntouch hook-ran\n")?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
    let review = |name| checkout::GitSibling::review(&repo.project, "mono", name, &[]);
    let folder = repo.destination("signup");
    assert!(
        checkout::GitSibling::review(&repo.project, "mono", "signup", &[folder.join("apps/web")])
            .is_err()
    );
    assert!(review("../elsewhere").is_err());
    let pinned = review("signup")?;
    assert_eq!(pinned.directory, folder);
    assert!(!folder.exists());
    fs::write(repo.project.join("src/readme"), "next commit")?;
    repo.commit("next");
    assert_ne!(pinned, review("signup")?);
    let made = pinned.create(&repo.project, "signup")?;
    assert_eq!(made.revision, pinned.commit);
    assert_eq!(made.source, folder.join("apps/web"));
    assert!(!folder.join("hook-ran").exists() && !folder.join("filter-ran").exists());
    assert_eq!(
        fs::read_to_string(made.source.join("src/readme"))?,
        "original"
    );
    assert_eq!(
        fs::read_to_string(repo.project.join("src/readme"))?,
        "next commit"
    );
    assert!(review("signup").is_err());
    Ok(())
}

#[test]
fn git_siblings_require_a_usable_manifest_for_the_same_project_in_head() -> Result<()> {
    let repo = Repo::new(false);
    let file = repo.project.join("parcela.yaml");
    let original = fs::read_to_string(&file)?;
    checkout::GitSibling::review(&repo.project, "mono", "signup", &[])?;
    for invalid in [
        "invalid: [".to_owned(),
        original.replace("mono", "other"),
        format!("{original}\nsharing: {{}}"),
        format!("{original}\n#{}", "x".repeat(config::MANIFEST_LIMIT)),
    ] {
        fs::write(&file, invalid)?;
        repo.commit("change manifest");
        fs::write(&file, &original)?;
        let worktrees = repo.run("git", &["worktree", "list", "--porcelain"]);
        assert!(checkout::GitSibling::review(&repo.project, "mono", "signup", &[]).is_err());
        let error = repo.create("signup").unwrap_err().to_string();
        assert!(
            error.contains("parcela.yaml") && error.contains("HEAD"),
            "{error}"
        );
        assert!(!repo.destination("signup").exists());
        assert_eq!(
            repo.run("git", &["worktree", "list", "--porcelain"]),
            worktrees
        );
    }
    repo.commit("restore manifest");
    repo.create("signup")?;
    Ok(())
}

#[test]
fn a_created_worktree_is_bound_to_the_reviewed_file_and_new_registration() -> Result<()> {
    let repo = Repo::new(false);
    let created = create(
        &repo.project,
        Create {
            name: "signup".into(),
        },
        &[],
        None,
    )?;
    let path = &created.sibling.checkout.source;
    let mut account = crate::machine::policy::tests::fixture().accounts.remove(0);
    account.fixture_state = Some(repo._tmp.path().join("state"));
    crate::state::private::directory(&account.state())?;
    let file = path.join("parcela.yaml");
    let original = fs::read_to_string(&file)?;
    fs::write(&file, format!("{original}\n# edited after checkout\n"))?;
    let error = created.sibling.register(&account).unwrap_err();
    assert!(error.to_string().contains("plan_changed"), "{error}");
    assert!(Catalog::registrations(&account)?.is_empty());
    fs::write(&file, original)?;
    let mut db = Catalog::open(&account, true)?;
    let first = db.register(path, None)?;
    let error = created.sibling.register(&account).unwrap_err();
    assert!(error.to_string().contains("workspace_changed"), "{error}");
    assert_eq!(db.by_path(path)?.unwrap().checkout, first.checkout);
    assert!(file.exists());
    Ok(())
}

#[test]
fn git_create_checks_the_materialized_manifest_and_retains_a_changed_checkout() -> Result<()> {
    let repo = Repo::new(false);
    let file = repo.project.join("parcela.yaml");
    let committed = format!("{}\n# $Id$\n", fs::read_to_string(&file)?);
    fs::write(&file, &committed)?;
    repo.commit("include an expandable Git identifier");
    let edited = committed.replace("touch service-ran", "echo edited");
    fs::write(&file, &edited)?;

    let attrs = repo.root.join(".git/info/attributes");
    fs::create_dir_all(attrs.parent().unwrap())?;
    fs::write(&attrs, "apps/web/parcela.yaml ident\n")?;
    let error = format!("{:#}", repo.create("changed").unwrap_err());
    let retained = repo.destination("changed");
    assert!(
        error.contains(&format!("checkout retained at {}", retained.display())),
        "{error}"
    );
    assert!(
        error.contains("differs from the reviewed Git revision"),
        "{error}"
    );
    assert!(fs::read_to_string(retained.join("apps/web/parcela.yaml"))?.contains("$Id: "));

    fs::write(&attrs, "apps/web/parcela.yaml text eol=crlf\n")?;
    repo.create("crlf")?;
    assert_eq!(
        fs::read_to_string(repo.destination("crlf").join("apps/web/parcela.yaml"))?,
        committed.replace('\n', "\r\n")
    );
    assert_eq!(fs::read_to_string(file)?, edited);
    Ok(())
}

#[test]
fn detached_git_uses_the_local_commit_and_preserves_the_nested_manifest() {
    let repo = Repo::new(false);
    let before = repo.run("git", &["show-ref"]);
    repo.run(
        "git",
        &["config", "filter.fixture.smudge", "touch filter-ran && cat"],
    );
    let hook = repo.root.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\ntouch hook-ran\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(repo.project.join("src/readme"), "uncommitted").unwrap();
    let made = repo.create("signup").unwrap();
    let destination = repo.destination("signup");
    let project = destination.join("apps/web");
    assert_eq!(made["name"], "signup");
    assert_eq!(made["vcs"], "git");
    assert_eq!(made["path"], json!(project));
    assert_eq!(made["root"], json!(destination));
    assert_eq!(
        made["revision"],
        repo.run("git", &["rev-parse", "HEAD"]).trim()
    );
    assert_eq!(repo.run("git", &["show-ref"]), before);
    assert_eq!(
        fs::read_to_string(project.join("src/readme")).unwrap(),
        "original"
    );
    assert_eq!(
        fs::read_to_string(repo.project.join("src/readme")).unwrap(),
        "uncommitted"
    );
    assert!(
        repo.run("git", &["worktree", "list", "--porcelain"])
            .contains("detached")
    );
    assert!(!destination.join("hook-ran").exists());
    assert!(!destination.join("filter-ran").exists());
    assert_eq!(
        repo.run("git", &["config", "--get", "filter.fixture.smudge"])
            .trim(),
        "touch filter-ran && cat"
    );
    assert!(!project.join("service-ran").exists());
    assert!(repo.create("signup").is_err());
    assert!(Manifest::load(&project.join("parcela.yaml")).is_ok());
}

#[test]
fn colocated_jj_creates_a_jj_sibling_from_the_current_working_copy() {
    let repo = Repo::new(true);
    fs::write(repo.project.join("src/readme"), "working copy").unwrap();
    let made = repo.create("signup").unwrap();
    let destination = repo.destination("signup");
    let project = destination.join("apps/web");
    assert_eq!(made["path"], json!(project));
    assert_eq!(made["vcs"], "jj");
    assert!(destination.join(".jj").is_dir());
    assert!(!destination.join(".git").exists());
    assert_eq!(
        fs::read_to_string(project.join("src/readme")).unwrap(),
        "working copy"
    );
    assert!(!project.join("service-ran").exists());
    assert!(repo.create("signup").is_err());
    let second = create(
        &project,
        Create {
            name: "second".into(),
        },
        &[],
        None,
    )
    .unwrap()
    .report();
    assert_eq!(
        second["path"],
        json!(repo.destination("second").join("apps/web"))
    );
}

#[test]
fn refuses_existing_paths_unsafe_names_and_broken_jj_without_fallback() {
    let repo = Repo::new(false);
    let empty = repo.destination("taken");
    fs::create_dir(&empty).unwrap();
    assert!(repo.create("taken").is_err());
    assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
    symlink(&empty, repo.destination("linked")).unwrap();
    assert!(repo.create("linked").is_err());
    assert!(repo.create("../outside").is_err());
    let dangling = repo.project.join("src/parcela.yaml");
    symlink("missing", &dangling).unwrap();
    assert!(repo.create("dangling").is_err());
    assert!(!repo.destination("dangling").exists());
    fs::remove_file(dangling).unwrap();
    fs::write(repo.root.join(".jj"), "broken").unwrap();
    assert!(repo.create("blocked").is_err());
    assert!(!repo.destination("blocked").exists());
}

#[test]
fn uncommitted_git_manifest_fails_before_creating_any_directory() {
    let repo = Repo::new(false);
    let nested = repo.project.join("src");
    init(&nested, write("serve")).unwrap();
    let error = repo.create("trial").unwrap_err().to_string();
    assert!(
        error.contains("commit apps/web/src/parcela.yaml"),
        "{error}"
    );
    assert!(!repo.destination("trial").exists());
}

#[test]
fn clap_keeps_preview_and_create_separate_from_launch() {
    use clap::{CommandFactory, Parser};
    #[derive(Parser)]
    struct Preview {
        #[command(flatten)]
        args: Init,
    }
    #[derive(Parser)]
    struct Sibling {
        #[command(flatten)]
        args: Create,
    }
    Preview::command().debug_assert();
    Sibling::command().debug_assert();
    assert!(Preview::try_parse_from(["init", "--write"]).is_err());
    assert!(
        Preview::try_parse_from(["init", "--prompt", "--write", "--command", "serve"]).is_err()
    );
    assert!(Preview::try_parse_from(["init", "--prompt"]).is_ok());
    assert!(Sibling::try_parse_from(["create", "trial", "--up"]).is_err());
    assert!(Sibling::try_parse_from(["create", "trial", "--branch", "stable"]).is_err());
}

#[test]
fn worktree_inventory_keeps_dirty_git_edits_and_joins_moves_by_identity() -> Result<()> {
    let repo = Repo::new(false);
    repo.create("signup")?;
    let mut db = Catalog::fixture(&repo._tmp.path().join("state"))?;
    let old = repo.destination("signup");
    let project = old.join("apps/web");
    let item = db.register(&project, Some("signup"))?;
    let id = item.checkout.id;
    let branch = repo.run("git", &["branch", "--show-current"]);
    let moved = repo.destination("renamed with spaces");
    fs::write(project.join("src/readme"), "dirty")?;
    repo.run(
        "git",
        &[
            "worktree",
            "move",
            old.to_str().unwrap(),
            moved.to_str().unwrap(),
        ],
    );
    let source = moved.join("apps/web");
    let overview = worktrees::inventory(Target::Path(repo.project.clone()), &db.all(false)?)?;
    let rows = overview["worktrees"].as_array().unwrap();
    let row = |path: &Path| rows.iter().find(|row| row["path"] == json!(path)).unwrap();
    assert_eq!(row(&repo.project)["state"], "unregistered");
    assert_eq!(row(&repo.project)["git"]["branch"], branch.trim());
    assert_eq!(row(&source)["state"], "moved");
    assert_eq!(row(&source)["workspace"], json!(id));
    assert_eq!(row(&source)["registered_path"], json!(project));
    assert!(row(&source)["git"]["branch"].is_null());
    assert_eq!(
        row(&source)["git"]["head"],
        repo.run("git", &["rev-parse", "HEAD"]).trim()
    );
    assert_eq!(db.all(false)?.len(), 1);
    assert_eq!(db.get(id)?.checkout.source, project);
    assert!(
        db.register(&source, None)
            .err()
            .unwrap()
            .to_string()
            .contains("reconnect")
    );
    let error = create(
        &repo.project,
        Create {
            name: "signup".into(),
        },
        std::slice::from_ref(&project),
        None,
    )
    .unwrap_err();
    assert!(error.to_string().contains("path_conflict"));
    assert!(!old.exists());
    let connected = db.reconnect(&item, &source, |_, _| Ok(()))?;
    assert_eq!(connected.id, id);
    assert_eq!(db.register(&source, None)?.checkout, connected);
    assert_eq!(db.get(id)?.revision, item.revision + 1);
    assert_eq!(fs::read_to_string(source.join("src/readme"))?, "dirty");
    assert!(!source.join("service-ran").exists());
    Ok(())
}

#[test]
fn a_stale_git_worktree_never_borrows_another_repositorys_registration() -> Result<()> {
    let repo = Repo::new(false);
    repo.create("signup")?;
    let mut db = Catalog::fixture(&repo._tmp.path().join("state"))?;
    let main = db.register(&repo.project, None)?;
    let root = repo.destination("signup");
    let path = root.join("apps/web");
    fs::rename(&root, repo.destination("saved"))?;
    let replacement = Repo::new(false);
    fs::rename(&replacement.root, &root)?;

    let check = |items: Vec<_>, state: &str| -> Result<()> {
        let inventory = worktrees::inventory(Target::Id(main.checkout.id), &items)?;
        let rows = inventory["worktrees"].as_array().unwrap();
        let row = rows.iter().find(|row| row["path"] == json!(path)).unwrap();
        assert_eq!(row["state"], state, "{row}");
        for field in ["git", "root", "workspace", "registered_path", "name", "run"] {
            assert!(row[field].is_null(), "{row}");
        }
        assert!(!row["next"].as_str().unwrap().contains("parcela"));
        Ok(())
    };
    check(db.all(false)?, "unverified")?;
    let foreign = db.register(&path, None)?;
    foreign.checkout.validate()?;
    check(db.all(false)?, "conflict")?;
    let dashboard = inspect_worktrees(&main, main.revision, &db.all(false)?)?;
    let conflict = &dashboard["worktrees"][1];
    assert_eq!(conflict["state"], "conflict");
    for key in ["name", "git", "project", "workspace", "revision", "next"] {
        assert!(conflict[key].is_null(), "{conflict}");
    }
    let view = worktrees::inventory(Target::Id(foreign.checkout.id), &db.all(false)?)?;
    let rows = view["worktrees"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["workspace"], json!(foreign.checkout.id));
    assert!(rows[0]["git"]["head"].is_string());
    Ok(())
}

#[test]
fn inventory_does_not_cross_nested_repository_or_symlink_boundaries() -> Result<()> {
    let repo = Repo::new(false);
    repo.create("signup")?;
    let root = repo.destination("signup");
    let path = root.join("apps/web");
    let check = || -> Result<()> {
        let view = worktrees::inventory(Target::Path(repo.project.clone()), &[])?;
        let rows = view["worktrees"].as_array().unwrap();
        let row = rows.iter().find(|row| row["path"] == json!(path)).unwrap();
        assert_eq!(row["state"], "unverified", "{row}");
        assert!(row["git"].is_null());
        assert!(!row["next"].as_str().unwrap().contains("parcela"));
        Ok(())
    };
    let marker = root.join("apps/.git");
    fs::create_dir(&marker)?;
    check()?;
    fs::remove_dir(&marker)?;
    fs::rename(&path, root.join("apps/saved"))?;
    symlink("saved", &path)?;
    check()?;
    fs::remove_file(&path)?;
    fs::rename(root.join("apps/saved"), &path)?;
    fs::rename(&root, repo.destination("saved"))?;
    symlink(&repo.root, &root)?;
    check()
}

#[test]
fn jj_inventory_does_not_snapshot_or_discard_edits_and_pins_the_repository() -> Result<()> {
    let repo = Repo::new(true);
    repo.create("signup")?;
    let mut db = Catalog::fixture(&repo._tmp.path().join("state"))?;
    let main = db.register(&repo.project, None)?;
    let old = repo.destination("signup");
    let project = old.join("apps/web");
    let linked = db.register(&project, Some("signup"))?;
    let op = || {
        repo.run(
            "jj",
            &[
                "--ignore-working-copy",
                "op",
                "log",
                "--limit",
                "1",
                "--no-graph",
                "--template",
                "id",
            ],
        )
    };
    let before = op();
    fs::write(repo.project.join("src/readme"), "dirty primary")?;
    fs::write(project.join("src/readme"), "dirty workspace")?;
    let view = worktrees::inventory(Target::Id(main.checkout.id), &db.all(false)?)?;
    let rows = view["worktrees"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(
        |row| row["jj_workspace"] == "signup" && row["workspace"] == json!(linked.checkout.id)
    ));
    let dashboard = inspect_worktrees(&linked, linked.revision, &db.all(false)?)?;
    assert!(dashboard["warning"].is_null(), "{dashboard}");
    let rows = dashboard["worktrees"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["jj_workspace"], "signup");
    assert_eq!(rows[1]["jj_workspace"], "default");
    for row in rows {
        assert_eq!(row["jj_commit"].as_str().unwrap().len(), 40);
        assert!(row["git"].is_null());
    }
    assert_eq!(op(), before);
    let new = repo.destination("moved");
    fs::rename(&old, &new)?;
    let source = new.join("apps/web");
    let connected = db.reconnect(&linked, &source, |_, _| Ok(()))?;
    assert_eq!(connected.id, linked.checkout.id);
    assert_eq!(connected.vcs, "jj");
    assert_eq!(
        fs::read_to_string(source.join("src/readme"))?,
        "dirty workspace"
    );
    assert_eq!(
        fs::read_to_string(repo.project.join("src/readme"))?,
        "dirty primary"
    );
    let other = Repo::new(true);
    fs::write(
        new.join(".jj/repo"),
        other.root.join(".jj/repo").to_str().unwrap(),
    )?;
    assert!(connected.validate().is_err());
    assert!(db.register(&source, None).is_err());
    Ok(())
}

#[test]
fn weak_registration_cannot_authorize_a_native_launch() -> Result<()> {
    let repo = Repo::new(false);
    let mut db = Catalog::fixture(&repo._tmp.path().join("state"))?;
    let checkout = db.register(&repo.project, None)?.checkout;
    for replace_store in [false, true] {
        let mut weak = checkout.clone();
        if replace_store {
            weak.repository.as_mut().unwrap().store = "device:123:456".into();
        } else {
            weak.identity = "device:123:456".into();
        }
        let err = weak.validate().unwrap_err();
        assert!(err.to_string().contains("checkout_unverifiable"), "{err}");
        assert!(weak.confirmed(None).is_err());
    }
    Ok(())
}

#[test]
fn reconnect_requires_stopped_original_project_and_free_path() -> Result<()> {
    let repo = Repo::new(false);
    let mut db = Catalog::fixture(&repo._tmp.path().join("state"))?;
    let item = db.register(&repo.project, None)?;
    let id = item.checkout.id;
    let before = fs::read(repo.project.join("parcela.yaml"))?;
    let moved = repo.destination("move");
    let source = moved.join("apps/web");
    fs::rename(&repo.root, &moved)?;
    let alias = repo.destination("linked");
    symlink(&moved, &alias)?;
    let invalid = |_: &_, _: &_| panic!("data must stay untouched on a failed verification");
    assert!(
        db.reconnect(&item, &alias.join("apps/web"), invalid)
            .is_err()
    );
    fs::create_dir_all(&repo.project)?;
    fs::write(repo.project.join("parcela.yaml"), &before)?;
    assert!(db.register(&repo.project, None).is_err());
    assert_eq!(item.checkout.state(), "replaced");
    assert!(db.reconnect(&item, &repo.project, invalid).is_err());
    let file = source.join("parcela.yaml");
    fs::write(
        &file,
        "version: 1\nproject: other\nservices:\n  web: {command: 'false'}\n",
    )?;
    assert!(db.reconnect(&item, &source, invalid).is_err());
    fs::write(&file, &before)?;
    fs::rename(moved.join(".git"), moved.join(".original"))?;
    fs::create_dir(moved.join(".git"))?;
    assert!(db.reconnect(&item, &source, invalid).is_err());
    fs::remove_dir(moved.join(".git"))?;
    fs::rename(moved.join(".original"), moved.join(".git"))?;
    let run = uuid::Uuid::new_v4();
    db.intent(id, run)?;
    assert!(db.reconnect(&item, &source, invalid).is_err());
    let live = db.get(id)?;
    assert!(db.reconnect(&live, &source, invalid).is_err());
    db.release(id, run)?;
    let fresh = db.get(id)?;
    let mut weaker = fresh.clone();
    weaker.checkout.identity = "device:123:456".into();
    assert!(db.reconnect(&weaker, &source, invalid).is_err());
    assert!(
        db.reconnect(&fresh, &source, |_, _| anyhow::bail!(
            "interrupted before commit"
        ))
        .is_err()
    );
    assert_eq!(db.get(id)?.checkout, item.checkout);
    let connected = db.reconnect(&fresh, &source, |_, _| Ok(()))?;
    assert_eq!(connected.id, id);
    assert_eq!(connected.label, item.checkout.label);
    assert_eq!(connected.project_id, item.checkout.project_id);
    assert_eq!(db.get(id)?.checkout.source, source);
    assert_eq!(fs::read(repo.project.join("parcela.yaml"))?, before);
    Ok(())
}

#[test]
fn cannot_move_into_another_registrations_missing_path() -> Result<()> {
    let root = tempfile::tempdir()?;
    let base = root.path().canonicalize()?;
    let mut db = Catalog::fixture(&base.join("state"))?;
    let a = base.join("a");
    let b = base.join("b");
    for dir in [&a, &b] {
        fs::create_dir(dir)?;
        init(
            dir,
            Init {
                name: Some("shop".into()),
                ..write("serve")
            },
        )?;
    }
    let first = db.register(&a, None)?;
    let second = db.register(&b, None)?;
    fs::rename(&b, base.join("away"))?;
    fs::rename(&a, &b)?;
    let error = db
        .reconnect(&first, &b, |_, _| panic!("no data changes"))
        .unwrap_err();
    assert!(error.to_string().contains("path_conflict"));
    assert_eq!(db.get(first.checkout.id)?.checkout, first.checkout);
    assert_eq!(db.get(second.checkout.id)?.checkout, second.checkout);
    let view = worktrees::inventory(Target::Path(b), &db.all(false)?)?;
    assert_eq!(view["worktrees"][0]["state"], "conflict");
    Ok(())
}

#[test]
fn linked_folder_names_shorten_only_new_reservations() -> Result<()> {
    use crate::machine::{edge::store::Store, policy};
    use std::os::unix::fs::MetadataExt;
    use uuid::Uuid;

    let repo = Repo::new(false);
    let root = repo._tmp.path().canonicalize()?;
    let mut db = Catalog::fixture(&root.join("state"))?;
    let mut machine = policy::tests::fixture();
    machine.edge_uid = root.metadata()?.uid();
    let owner = &machine.accounts[0];
    let edge = Store::fixture(&root, &machine)?;
    for name in ["docs", "feature"] {
        repo.create(name)?;
        let path = repo.destination(name).join("apps/web");
        let checkout = db.register(&path, None)?.checkout;
        assert_eq!(checkout.label, format!("mono-{name}"));
        let manifest = project_manifest(&path)?;
        let mut plan = checkout.plan(&manifest, Uuid::new_v4());
        assert_eq!(plan.services["web"], "mono");
        if name == "docs" {
            // A pre-existing reservation keeps its original browser origin.
            plan.services.insert("web".into(), "mono-docs-mono".into());
        }
        let first = edge.prepare(&machine, owner, &plan)?;
        let host = &first.endpoints["web"].0;
        let stem = host.hostname.rsplit_once('-').unwrap().0;
        assert_eq!(stem, plan.services["web"]);
        edge.finish(owner.id, plan.run)?;
        let restart = checkout.plan(&manifest, Uuid::new_v4());
        let next = edge.prepare(&machine, owner, &restart)?;
        assert_eq!(host, &next.endpoints["web"].0);
        edge.finish(owner.id, restart.run)?;
    }
    Ok(())
}

#[test]
fn git_registration_survives_branch_renames_but_rejects_broken_backlinks() -> Result<()> {
    let repo = Repo::new(false);
    let mut db = Catalog::fixture(&repo._tmp.path().join("state"))?;
    let main = db.register(&repo.project, None)?;
    repo.run("git", &["branch", "-m", "other-name"]);
    assert_eq!(main.checkout, db.register(&repo.project, None)?.checkout);
    repo.create("trial")?;
    let path = repo.destination("trial");
    let trial = db.register(&path.join("apps/web"), None)?;
    let moved = path.with_file_name("renamed");
    fs::rename(&path, &moved)?;
    let source = moved.join("apps/web");
    assert!(
        db.reconnect(&trial, &source, |_, _| panic!("broken backlink"))
            .is_err()
    );
    repo.run("git", &["worktree", "repair", moved.to_str().unwrap()]);
    let reconnected = db.reconnect(&trial, &source, |_, _| Ok(()))?;
    assert_eq!(reconnected.id, trial.checkout.id);
    assert_eq!(reconnected.role, crate::state::workspace::Role::Preview);
    assert_eq!(main.checkout, db.register(&repo.project, None)?.checkout);
    Ok(())
}

#[test]
fn native_selection_keeps_parent_commands_out_of_nested_checkouts() -> Result<()> {
    use crate::project::checkout::native_project_root;
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    init(&root, write("touch parent-ran"))?;
    let nested = root.join("nested");
    let subdir = nested.join("src");
    fs::create_dir_all(&subdir)?;
    assert_eq!(native_project_root(&subdir)?.as_ref(), Some(&root));
    for marker in [".git", ".jj"] {
        let file = nested.join(marker);
        fs::create_dir(&file)?;
        assert_eq!(native_project_root(&subdir)?, None);
        fs::remove_dir(&file)?;
        symlink("missing", &file)?;
        assert_eq!(native_project_root(&subdir)?, None);
        fs::remove_file(&file)?;
    }
    let manifest = nested.join("parcela.yaml");
    for target in [root.join("parcela.yaml"), root.join("missing")] {
        symlink(target, &manifest)?;
        assert!(native_project_root(&subdir).is_err());
        fs::remove_file(&manifest)?;
    }
    fs::write(nested.join(".git"), "gitdir: missing")?;
    assert_eq!(native_project_root(&subdir)?, None);
    init(
        &nested,
        Init {
            name: Some("inner".into()),
            ..write("serve")
        },
    )?;
    assert_eq!(native_project_root(&subdir)?, Some(nested));
    assert!(native_project_root(&manifest).is_err());
    assert!(!root.join("parent-ran").exists());
    Ok(())
}

#[test]
fn inspect_git_returns_only_the_selected_head_and_change_counts() -> Result<()> {
    let repo = Repo::new(false);
    let mut db = Catalog::fixture(&repo._tmp.path().join("state"))?;
    let item = db.register(&repo.project, None)?;
    fs::write(repo.project.join("src/readme"), "changed")?;
    fs::write(repo.project.join("personal-file"), "private")?;
    let details = inspect(&item, item.revision)?;
    assert_eq!(
        details["branch"],
        repo.run("git", &["branch", "--show-current"]).trim()
    );
    assert_eq!(
        details["commit"],
        repo.run("git", &["rev-parse", "HEAD"]).trim()
    );
    assert!(!details.to_string().contains("personal-file"));
    assert_eq!(details["changes"]["state"], "checked");
    assert_eq!(details["changes"]["changed"], 1);
    assert_eq!(details["changes"]["untracked"], 1);
    assert!(inspect(&item, item.revision + 1).is_err());
    repo.run("git", &["config", "filter.fixture.clean", "false"]);
    let filtered = inspect(&item, item.revision)?;
    assert_eq!(filtered["changes"]["reason"], "Git filters configured");
    assert!(!repo.project.join("service-ran").exists());
    fs::rename(&repo.project, repo.root.join("saved"))?;
    fs::create_dir(&repo.project)?;
    assert!(inspect(&item, item.revision).is_err());
    Ok(())
}

#[test]
fn inspect_worktrees_checks_the_registration_and_only_lists_verified_refs() -> Result<()> {
    let repo = Repo::new(false);
    repo.create("signup")?;
    repo.create("unregistered")?;
    let sibling = repo.destination("signup").join("apps/web");
    let mut db = Catalog::fixture(&repo._tmp.path().join("state"))?;
    let main = db.register(&repo.project, None)?;
    let linked = db.register(&sibling, Some("signup"))?;
    let run = uuid::Uuid::new_v4();
    db.intent(main.checkout.id, run)?;
    let items = db.all(false)?;
    assert!(inspect_worktrees(&main, main.revision, &items).is_err());
    assert!(inspect_worktrees(&linked, linked.revision + 1, &items).is_err());
    let marker = repo.root.join("filter-ran");
    repo.run(
        "git",
        &[
            "config",
            "filter.fixture.clean",
            &format!("touch {}", marker.display()),
        ],
    );
    fs::write(repo.project.join("src/readme"), "private edit")?;
    let view = inspect_worktrees(&linked, linked.revision, &items)?;
    assert!(view["warning"].is_null(), "{view}");
    assert_eq!(view["workspace"], json!(linked.checkout.id));
    assert_eq!(view["revision"], linked.revision);
    let rows = view["worktrees"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["workspace"], view["workspace"]);
    assert_eq!(rows[0]["active"], false);
    assert_eq!(rows[0]["state"], "registered");
    assert!(rows[0]["git"]["branch"].is_null());
    let active = rows.iter().find(|row| row["active"] == true).unwrap();
    assert_eq!(active["workspace"], json!(main.checkout.id));
    assert_eq!(active["run"], json!(run));
    assert_eq!(
        active["git"]["branch"],
        repo.run("git", &["branch", "--show-current"]).trim()
    );
    assert_eq!(active["git"]["head"], rows[0]["git"]["head"]);
    let unregistered = rows
        .iter()
        .find(|row| row["state"] == "unregistered")
        .unwrap();
    assert!(unregistered["workspace"].is_null());
    assert!(unregistered["next"].as_str().unwrap().contains("Review"));
    assert!(db.all(false)? == items);
    assert!(!view.to_string().contains("private edit"));
    assert!(!marker.exists() && !sibling.join("service-ran").exists());
    fs::rename(repo.destination("signup"), repo.destination("moved"))?;
    assert!(inspect_worktrees(&linked, linked.revision, &items).is_err());
    Ok(())
}

#[test]
fn inspect_worktrees_bounds_the_list_and_keeps_tool_diagnostics_private() -> Result<()> {
    let repo = Repo::new(false);
    let mut db = Catalog::fixture(&repo._tmp.path().join("state"))?;
    let main = db.register(&repo.project, None)?;
    fs::write(repo.root.join(".git/config"), "[private-diagnostic")?;
    let mut items = db.all(false)?;
    let fallback = inspect_worktrees(&main, main.revision, &items)?;
    assert!(
        fallback["warning"]
            .as_str()
            .unwrap()
            .contains("unavailable")
    );
    assert!(!fallback.to_string().contains("private-diagnostic"));
    assert_eq!(
        fallback["worktrees"][0]["workspace"],
        json!(main.checkout.id)
    );
    assert!(fallback["worktrees"][0]["git"].is_null());
    for index in 0..130 {
        let mut missing = main.clone();
        missing.checkout.source = repo._tmp.path().join(format!("absent-{index}"));
        missing.checkout.identity = format!("born:fixture-{index}");
        missing.checkout.id = uuid::Uuid::new_v4();
        items.push(missing);
    }
    let view = inspect_worktrees(&main, main.revision, &items)?;
    let rows = view["worktrees"].as_array().unwrap();
    assert_eq!(rows.len(), 128);
    assert_eq!(rows[0]["workspace"], json!(main.checkout.id));
    assert!(
        rows[1..]
            .iter()
            .all(|row| row["state"] == "missing" && row["next"].is_null())
    );
    assert!(view["warning"].as_str().unwrap().contains("too large"));
    Ok(())
}

#[test]
fn inspect_jj_reads_the_recorded_revision_without_snapshotting_edits() -> Result<()> {
    let repo = Repo::new(true);
    let mut db = Catalog::fixture(&repo._tmp.path().join("state"))?;
    let item = db.register(&repo.project, None)?;
    let revision = || {
        repo.run(
            "jj",
            &[
                "--ignore-working-copy",
                "log",
                "-r",
                "@",
                "--no-graph",
                "--template",
                "commit_id",
            ],
        )
    };
    let before = revision();
    fs::write(repo.project.join("src/readme"), "unrecorded")?;
    let details = inspect(&item, item.revision)?;
    assert_eq!(details["jj_workspace"], "default");
    assert_eq!(details["commit"], before);
    assert_eq!(revision(), before);
    assert!(details["branch"].is_null() && details["changes"].is_null());
    assert_eq!(
        fs::read_to_string(repo.project.join("src/readme"))?,
        "unrecorded"
    );
    Ok(())
}

mod removal;
