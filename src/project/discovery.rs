//! Read-only VCS inventory. Discovery never registers, creates, snapshots, or removes a checkout.
use crate::process;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeSet,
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
    let root = root(source)?;
    if root.join(".jj").is_dir() {
        return None;
    }
    discover(root)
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
            git: None,
        }]);
    };
    let jj = root.join(".jj").is_dir();
    let mut command = Command::new(if jj { "jj" } else { "git" });
    if jj {
        command.arg("--repository").arg(root).args([
            "--ignore-working-copy",
            "--at-op=@",
            "--color=never",
            "--no-pager",
            "workspace",
            "list",
            "--template",
            "name ++ \"\\0\" ++ root ++ \"\\0\"",
        ]);
    } else {
        command
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .args([
                "--no-optional-locks",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .arg("-C")
            .arg(root)
            .args(["worktree", "list", "--porcelain", "-z"]);
    }
    let output = process::capture(&mut command, Duration::from_secs(3), 512000)?;
    ensure!(
        output.status.success(),
        "{} discovery unavailable (jj needs workspace root templates, tested with 0.40): {}",
        if jj { "jj" } else { "Git" },
        String::from_utf8_lossy(&output.stderr)
    );
    if jj {
        parse_jj(&output.stdout)
    } else {
        parse_git(&output.stdout)
    }
}
fn parse_jj(bytes: &[u8]) -> Result<Vec<Checkout>> {
    let text = std::str::from_utf8(bytes)?;
    let fields = text.split_terminator('\0').collect::<Vec<_>>();
    let (rows, remainder) = fields.as_chunks::<2>();
    ensure!(remainder.is_empty(), "invalid jj workspace inventory");
    let mut checkouts = Vec::new();
    for row in rows {
        let path = PathBuf::from(row[1]);
        if !path.is_absolute() {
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
        checkouts.push(Checkout {
            source: path,
            name: Some(row[0].into()),
            git: None,
        });
    }
    Ok(checkouts)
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
        assert!(super::parse_jj(b"odd\0fields\0count\0").is_err());
    }
}
