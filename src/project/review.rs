//! On-demand cleanup review. Never run this work in the polling inventory.
use crate::process;
use serde::Serialize;
use std::{path::Path, time::Duration};

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GitReview {
    Checked {
        changed: usize,
        untracked: usize,
        ahead: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<&'static str>,
    },
    Unknown {
        reason: &'static str,
    },
}

impl GitReview {
    /// A missing or replaced path must not fall through to a parent repository.
    pub fn inspect(source: &Path, exists: bool, matches: bool) -> Option<Self> {
        if !exists {
            return Some(Self::Unknown {
                reason: "missing checkout",
            });
        }
        if !matches {
            return Some(Self::Unknown {
                reason: "no matching checkout",
            });
        }
        let root = super::discovery::root(source)?;
        if root.join(".jj").is_dir() {
            return None;
        }
        Some(scan(root).unwrap_or(Self::Unknown {
            reason: "Git review unavailable",
        }))
    }
}

fn scan(root: &Path) -> Option<GitReview> {
    let run = |args: &[&str]| {
        let mut git = super::git(root);
        git.arg("--git-dir")
            .arg(root.join(".git"))
            .arg("--work-tree")
            .arg(root)
            .env_remove("GIT_CONFIG")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .args(args);
        let output = process::capture(&mut git, Duration::from_secs(2), 512_000).ok()?;
        (output.status.success() && output.stderr.is_empty()).then_some(output.stdout)
    };
    // Even a porcelain status can run a clean filter when comparing a tracked
    // file. Check all effective scopes first, including conditional includes.
    let keys = run(&["config", "--includes", "--name-only", "--null", "--list"])?;
    if keys.split(|&b| b == 0).any(|key| {
        key.starts_with(b"filter.") && (key.ends_with(b".clean") || key.ends_with(b".process"))
    }) {
        return Some(GitReview::Unknown {
            reason: "Git filters configured",
        });
    }
    let status = run(&[
        "-c",
        "status.verbose=false",
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--ahead-behind",
        "--no-renames",
        "--ignore-submodules=all",
        "--untracked-files=all",
    ])?;
    parse(&status)
}

// NUL records preserve arbitrary path bytes. With rename detection disabled a
// tracked path occupies exactly one record, even if staged and edited again.
fn parse(status: &[u8]) -> Option<GitReview> {
    let mut changed = 0;
    let mut untracked = 0;
    let mut ahead = None;
    let mut branch = None;
    let mut head = None;
    let mut upstream = false;
    for record in status.strip_suffix(&[0])?.split(|&b| b == 0) {
        if let Some(value) = record.strip_prefix(b"# branch.oid ") {
            head = Some(value);
        } else if let Some(value) = record.strip_prefix(b"# branch.head ") {
            branch = Some(value);
        } else if record.starts_with(b"# branch.upstream ") {
            upstream = true;
        } else if let Some(value) = record.strip_prefix(b"# branch.ab +") {
            let count = value.split(|&b| b == b' ').next()?;
            ahead = Some(std::str::from_utf8(count).ok()?.parse().ok()?);
        } else if record.starts_with(b"? ") {
            untracked += 1;
        } else if record.starts_with(b"1 ") || record.starts_with(b"u ") {
            changed += 1;
        } else if !record.starts_with(b"# ") {
            return None;
        }
    }
    let reason = match (head?, branch?, upstream, ahead) {
        (b"(initial)", ..) => Some("no commits"),
        (_, b"(detached)", ..) => Some("detached HEAD"),
        (_, _, false, _) => Some("no upstream"),
        (_, _, _, None) => Some("upstream unavailable"),
        _ => None,
    };
    Some(GitReview::Checked {
        changed,
        untracked,
        ahead,
        reason,
    })
}
