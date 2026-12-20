//! Read-only VCS inventory. Discovery never registers, creates, snapshots, or removes a checkout.
use crate::process;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs::OpenOptions,
    io::{ErrorKind, Read},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::Duration,
};

/// One checkout of the repository: its root and, for a jj workspace, its name.
#[derive(Debug)]
pub struct Checkout {
    pub source: PathBuf,
    pub name: Option<String>,
    pub jj_commit: Option<String>,
    pub git: Option<GitHead>,
}

/// Read from Git's worktree inventory. This never inspects files, runs clean filters,
/// invokes a filesystem monitor, or needs a remote. An unborn branch has no commit.
#[derive(Debug, Default, Serialize)]
pub struct GitHead {
    pub branch: Option<String>,
    pub head: Option<String>,
}

/// Only the human-readable ref and abbreviated commit belong on local browser surfaces.
pub fn git_label(row: &Value) -> Option<String> {
    let git = row.get("git")?;
    let branch = git["branch"].as_str().unwrap_or("detached");
    let head = git["head"]
        .as_str()
        .and_then(|head| head.get(..8))
        .unwrap_or("no commits");
    Some(format!("{branch} · {head}"))
}

pub(crate) fn root(source: &Path) -> Option<&Path> {
    source
        .ancestors()
        .find(|path| path.join(".jj").is_dir() || path.join(".git").exists())
}

pub(crate) fn git_at(source: &Path) -> Option<GitHead> {
    // Git reports physical worktree paths, including /private/var for /var on macOS.
    let root = root(source)?.canonicalize().ok()?;
    if root.join(".jj").is_dir() {
        return None;
    }
    discover(&root)
        .ok()?
        .into_iter()
        .find(|checkout| checkout.source == root)?
        .git
}

/// Every jj workspace or Git worktree of the repository holding `source`, or `source` alone
/// when it is not under version control.
pub fn discover(source: &Path) -> Result<Vec<Checkout>> {
    let source = source
        .canonicalize()
        .context("discovery requires an existing source directory")?;
    ensure!(source.is_dir(), "discovery requires a directory");
    let Some(root) = root(&source) else {
        return Ok(vec![Checkout {
            source,
            name: None,
            jj_commit: None,
            git: None,
        }]);
    };
    if root.join(".jj").is_dir() {
        let mut command = Command::new("jj");
        command
            .arg("--repository")
            .arg(root)
            .args(["--color=never", "--no-pager"]);
        Ok(jj_inventory(command, false)?.entries)
    } else {
        git_entries(super::git(root))
    }
}

pub(crate) struct Inventory {
    pub entries: Vec<Checkout>,
    pub incomplete: bool,
}

/// The agent already verified this exact root. Never select a parent or use
/// the caller's shell, private project inputs, or per-user tool configuration.
pub(crate) fn dashboard(root: &Path, vcs: &str) -> Result<Inventory> {
    ensure!(matches!(vcs, "git" | "jj"), "not_a_repository");
    if vcs == "jj" {
        return DashboardJj::new(root)?.inventory();
    }
    let mut command = super::git(root);
    isolate_agent_tool(&mut command);
    command
        .arg("--git-dir")
        .arg(root.join(".git"))
        .arg("--work-tree")
        .arg(root);
    let entries = git_entries(command)?;
    Ok(Inventory {
        incomplete: !entries.iter().any(|entry| entry.source == root),
        entries,
    })
}

#[cfg(target_os = "macos")]
mod darwin;

pub(crate) fn git_pointer(path: &Path, prefix: &str) -> Result<PathBuf> {
    resolve_pointer(path, Some(prefix))
}

pub(crate) fn jj_pointer(path: &Path) -> Result<PathBuf> {
    resolve_pointer(path, None)
}

fn resolve_pointer(path: &Path, git_prefix: Option<&str>) -> Result<PathBuf> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("inspect {}", path.display()))?;
    ensure!(file.metadata()?.is_file(), "expected a regular VCS pointer");
    let mut text = String::new();
    file.take(8193).read_to_string(&mut text)?;
    let target = if let Some(prefix) = git_prefix {
        text.strip_prefix(prefix)
            .context("invalid Git pointer")?
            .trim_end_matches(['\r', '\n'])
    } else {
        // jj resolves the whole file as a path. Trimming even a final LF
        // could inspect one store and let jj operate on another.
        ensure!(!text.contains(['\r', '\n']), "invalid jj pointer");
        text.as_str()
    };
    ensure!(
        !target.is_empty() && text.len() <= 8192,
        "invalid VCS pointer"
    );
    path.parent()
        .context("missing VCS pointer directory")?
        .join(target)
        .canonicalize()
        .with_context(|| format!("unresolved VCS link at {}", path.display()))
}

pub(crate) fn jj_store(workspace: &Path) -> Result<(PathBuf, bool)> {
    let marker = workspace.join("repo");
    let kind = marker.symlink_metadata()?;
    if kind.is_dir() {
        return Ok((marker, false));
    }
    ensure!(kind.is_file(), "invalid jj repository pointer");
    Ok((jj_pointer(&marker)?, true))
}

// Even a read-only jj command can migrate a legacy config into the owner's
// home. Check both config generations before spawning any dashboard command.
fn check_jj_config(root: &Path) -> Result<()> {
    let workspace = root.join(".jj");
    ensure!(
        root.canonicalize()? == root && workspace.symlink_metadata()?.is_dir(),
        "invalid jj workspace"
    );
    let (store, _) = jj_store(&workspace)?;
    ensure!(store.symlink_metadata()?.is_dir(), "invalid jj store");
    for path in [
        workspace.join("workspace-config.toml"),
        store.join("config.toml"),
    ] {
        ensure!(
            path.symlink_metadata()
                .is_err_and(|e| e.kind() == ErrorKind::NotFound),
            "use jj in a terminal to migrate legacy repository or workspace settings"
        );
    }
    // Modern jj keeps settings outside the checkout. Only regular, bounded
    // config IDs are allowed. jj resolves them in a disposable directory.
    for path in [
        workspace.join("workspace-config-id"),
        store.join("config-id"),
    ] {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            other => other?,
        };
        ensure!(file.metadata()?.is_file(), "invalid jj configuration ID");
        let mut id = Vec::new();
        file.take(21).read_to_end(&mut id)?;
        ensure!(
            id.len() == 20 && id.iter().all(u8::is_ascii_hexdigit),
            "invalid jj configuration ID"
        );
    }
    Ok(())
}

pub(crate) fn isolate_agent_tool(command: &mut Command) {
    command
        .current_dir("/")
        .env_clear()
        .env(
            "PATH",
            if cfg!(target_os = "macos") {
                "/usr/bin:/bin"
            } else {
                "/usr/local/bin:/usr/bin:/bin"
            },
        )
        .env("LANG", "C.UTF-8")
        // An absent HOME permits a passwd lookup. Explicitly deny per-user
        // storage even if metadata changes between the check and the command.
        .env("HOME", "/dev/null")
        .env("XDG_CONFIG_HOME", "/dev/null")
        .env("XDG_DATA_HOME", "/dev/null")
        .env("XDG_CACHE_HOME", "/dev/null")
        .env("XDG_STATE_HOME", "/dev/null")
        .env("JJ_CONFIG", "")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0");
}

fn jj_executable() -> Result<Command> {
    // CI installs jj outside the account agent's trusted tool directories.
    #[cfg(test)]
    if let Some(path) = std::env::var_os("PARCELA_TEST_JJ") {
        ensure!(
            Path::new(&path).is_absolute(),
            "PARCELA_TEST_JJ must be an absolute path"
        );
        return Ok(Command::new(path));
    }
    #[cfg(target_os = "macos")]
    {
        darwin::dashboard_jj()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(Command::new("jj"))
    }
}

/// One review or mutation. jj may write secure-config metadata even while
/// listing workspaces. Keep that metadata private to this operation, including
/// the inventory and subsequent strict, warning-free deletion checks.
pub(crate) struct DashboardJj<'a> {
    pub root: &'a Path,
    home: tempfile::TempDir,
}

impl<'a> DashboardJj<'a> {
    pub fn new(root: &'a Path) -> Result<Self> {
        let home = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .prefix("parcela-jj-")
            .tempdir()?;
        Ok(Self { root, home })
    }

    pub fn command(&self) -> Result<Command> {
        let root = self.root;
        check_jj_config(root)?;
        let mut command = jj_executable()?;
        isolate_agent_tool(&mut command);
        for key in [
            "HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
        ] {
            command.env(key, self.home.path());
        }
        command.arg("--repository").arg(root).args([
            "--color=never",
            "--no-pager",
            r#"--config=git.executable-path="/dev/null""#,
            r#"--config=signing.behavior="drop""#,
            r#"--config=fsmonitor.backend="none""#,
        ]);
        Ok(command)
    }

    pub fn inventory(&self) -> Result<Inventory> {
        let mut inventory = jj_inventory(self.command()?, true)?;
        inventory.incomplete |= !inventory
            .entries
            .iter()
            .any(|entry| entry.source == self.root);
        Ok(inventory)
    }
}

fn jj_inventory(mut command: Command, dashboard: bool) -> Result<Inventory> {
    command.args([
        "--ignore-working-copy",
        "--at-op=@",
        "workspace",
        "list",
        "--template",
        if dashboard {
            r#"self.name() ++ "\0" ++ self.root() ++ "\0" ++ self.target().commit_id() ++ "\0""#
        } else {
            r#"name ++ "\0" ++ root ++ "\0""#
        },
    ]);
    parse_jj(&output(command, "jj")?, dashboard)
}

fn git_entries(mut command: Command) -> Result<Vec<Checkout>> {
    command.args(["worktree", "list", "--porcelain", "-z"]);
    parse_git(&output(command, "Git")?)
}

fn output(mut command: Command, tool: &str) -> Result<Vec<u8>> {
    let output = process::capture(&mut command, Duration::from_secs(3), 512000)?;
    ensure!(
        output.status.success(),
        "{tool} discovery unavailable: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.stdout)
}

fn parse_jj(bytes: &[u8], dashboard: bool) -> Result<Inventory> {
    let text = std::str::from_utf8(bytes)?;
    let fields = text.split_terminator('\0').collect::<Vec<_>>();
    let rows = fields.chunks_exact(if dashboard { 3 } else { 2 });
    ensure!(
        rows.remainder().is_empty(),
        "invalid jj workspace inventory"
    );
    let mut entries = Vec::new();
    let mut incomplete = false;
    for row in rows {
        let path = PathBuf::from(row[1]);
        if !path.is_absolute() {
            // Older jj workspaces may lack recorded roots. Never pass an
            // unverified name into an agent diagnostic or browser response.
            if dashboard {
                incomplete = true;
                continue;
            }
            // The proxy inventories checkouts every few seconds; say this once per workspace.
            static NOTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
            if NOTED
                .lock()
                .is_ok_and(|mut noted| noted.insert(row[0].to_owned()))
            {
                crate::paint::Paint::note(&format!(
                    "jj workspace {:?} has no readable root; omitted from checkout inventory",
                    row[0]
                ));
            }
            continue;
        }
        let jj_commit = row.get(2).copied();
        ensure!(
            jj_commit.is_none_or(
                |id| matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
            ),
            "invalid jj commit"
        );
        entries.push(Checkout {
            source: path,
            name: Some(row[0].into()),
            jj_commit: jj_commit.map(str::to_owned),
            git: None,
        });
    }
    Ok(Inventory {
        entries,
        incomplete,
    })
}
fn parse_git(bytes: &[u8]) -> Result<Vec<Checkout>> {
    let mut rows = Vec::new();
    let mut current: Option<Checkout> = None;
    for field in std::str::from_utf8(bytes)?.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            ensure!(current.is_none(), "invalid Git worktree record");
            let path = PathBuf::from(path);
            ensure!(
                path.is_absolute(),
                "Git returned a nonabsolute worktree root"
            );
            current = Some(Checkout {
                source: path,
                name: None,
                jj_commit: None,
                git: None,
            });
        } else if let Some(head) = field.strip_prefix("HEAD ")
            && let Some(row) = current.as_mut()
            && matches!(head.len(), 40 | 64)
            && head.bytes().all(|byte| byte.is_ascii_hexdigit())
            && head.bytes().any(|byte| byte != b'0')
        {
            row.git.get_or_insert_default().head = Some(head.to_owned());
        } else if let Some(branch) = field.strip_prefix("branch refs/heads/")
            && let Some(row) = current.as_mut()
            && !branch.is_empty()
            && !branch.chars().any(char::is_control)
        {
            row.git.get_or_insert_default().branch = Some(branch.to_owned());
        } else if field.is_empty()
            && let Some(row) = current.take()
        {
            rows.push(row);
        }
    }
    ensure!(current.is_none(), "incomplete Git worktree inventory");
    Ok(rows)
}
#[cfg(test)]
mod tests {
    use std::{
        ffi::OsStr,
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn trusted_jj_rejects_config_before_spawn_in_main_and_linked_workspaces() -> anyhow::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let home = temp.path().canonicalize()?;
        let main = home.join("main");
        let linked = home.join("linked");
        let store = main.join(".jj/repo");
        fs::create_dir_all(&store)?;
        fs::create_dir_all(linked.join(".jj"))?;
        fs::write(linked.join(".jj/repo"), "../../main/.jj/repo")?;
        for root in [&main, &linked] {
            let session = super::DashboardJj::new(root)?;
            let command = session.command()?;
            let scratch = session.home.path().to_owned();
            assert_eq!(fs::metadata(&scratch)?.permissions().mode() & 0o777, 0o700);
            for name in [
                "HOME",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_CACHE_HOME",
                "XDG_STATE_HOME",
                "JJ_CONFIG",
            ] {
                let value = command.get_envs().find(|(key, _)| *key == name).unwrap().1;
                let expected = if name == "JJ_CONFIG" {
                    OsStr::new("")
                } else {
                    scratch.as_os_str()
                };
                assert_eq!(value, Some(expected));
            }
            for marker in [
                store.join("config.toml"),
                store.join("config-id"),
                root.join(".jj/workspace-config.toml"),
                root.join(".jj/workspace-config-id"),
            ] {
                // The helper must refuse even to construct a command. A
                // failed subprocess could already have migrated a config.
                fs::write(&marker, "# fixture")?;
                assert!(session.command().is_err());
                fs::remove_file(&marker)?;
                symlink("missing-target", &marker)?;
                assert!(session.command().is_err());
                fs::remove_file(&marker)?;
            }
            drop(session);
            assert!(!scratch.exists());
        }
        Ok(())
    }

    #[test]
    fn jj_never_trims_a_pointer_to_a_different_store() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let store = root.join("store");
        let pointer = root.join(".jj/repo");
        fs::create_dir(&store)?;
        fs::create_dir(root.join(".jj"))?;
        for target in ["store\n", "store\r", "store\r\n"] {
            fs::create_dir(root.join(target))?;
            fs::write(&pointer, format!("../{target}"))?;
            assert_eq!(super::git_pointer(&pointer, "")?, store);
            assert!(super::jj_pointer(&pointer).is_err());
            assert!(super::DashboardJj::new(&root)?.command().is_err());
        }
        Ok(())
    }

    #[test]
    fn nul_inventory_preserves_paths_and_detached_state() {
        let rows = super::parse_git(b"worktree /tmp/with\nnewline\0HEAD abc0123456789abcdef0123456789abcdef01234\0branch refs/heads/main\0\0worktree /tmp/detached\0HEAD def0123456789abcdef0123456789abcdef01234\0detached\0\0").unwrap();
        assert_eq!(rows[0].source.to_str().unwrap(), "/tmp/with\nnewline");
        assert_eq!(rows[1].source.to_str().unwrap(), "/tmp/detached");
        let main = rows[0].git.as_ref().unwrap();
        assert_eq!(main.branch.as_deref(), Some("main"));
        assert!(main.head.as_deref().unwrap().starts_with("abc"));
        let detached = rows[1].git.as_ref().unwrap();
        assert!(detached.branch.is_none());
        assert!(detached.head.as_deref().unwrap().starts_with("def"));
        assert!(super::parse_jj(b"odd\0fields\0count\0", false).is_err());
    }

    #[test]
    fn dashboard_marks_missing_jj_roots_and_requires_recorded_commits() {
        let id = "b".repeat(40);
        let bytes = format!("lost\0\0{id}\0current\0/tmp/project\0{id}\0");
        let view = super::parse_jj(bytes.as_bytes(), true).unwrap();
        assert!(view.incomplete);
        assert_eq!(view.entries.len(), 1);
        assert_eq!(view.entries[0].name.as_deref(), Some("current"));
        assert_eq!(view.entries[0].jj_commit.as_ref(), Some(&id));
        assert!(super::parse_jj(b"current\0/tmp/project\0not-an-id\0", true).is_err());
    }
}
