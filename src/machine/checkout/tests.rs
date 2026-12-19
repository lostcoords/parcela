use super::*;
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
    let manifest = Manifest::parse(preview["yaml"].as_str().unwrap()).unwrap();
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
    assert_eq!(preview["yaml"], fs::read_to_string(&file).unwrap());
    let manifest = Manifest::load(&file).unwrap();
    assert_eq!(manifest.project.name, "true");
    assert_eq!(manifest.processes["web"].command, command);
    assert!(manifest.hooks.iter().next().is_none());
    assert!(init(&dir, write("replacement")).is_err());
    assert_eq!(preview["yaml"], fs::read_to_string(&file).unwrap());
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
            repo.run(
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
                    "-m",
                    "fixture",
                ],
            );
        }
        repo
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
        create(&self.project.join("src"), Create { name: name.into() })
    }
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
    )
    .unwrap();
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
