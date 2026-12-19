//! Explicit, read-only checkout review. No discovery during dashboard polling.
//! Return only the selected checkout's identity and aggregate change counts.
use super::Repository;
use crate::{
    machine::account::catalog::Item,
    process,
    project::{discovery, review::GitReview},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{path::Path, process::Command, time::Duration};

pub(in crate::machine) fn inspect(item: &Item, revision: i64) -> Result<Value> {
    ensure!(revision == item.revision, "workspace_changed");
    let checkout = &item.checkout;
    checkout.validate()?;
    let repo = Repository::locate(&checkout.source)?;
    ensure!(matches!(repo.vcs, "git" | "jj"), "not_a_repository");
    // Leave VCS diagnostics and unrelated paths on the host.
    let (branch, revision_id, changes, name) = if repo.vcs == "git" {
        let (changes, git) = GitReview::snapshot(repo.root);
        // An unavailable status (e.g. a configured filter) has no counts.
        // Still show the revision if the read-only inventory is available.
        let git = git
            .or_else(|| discovery::git_at(repo.root))
            .context("git_head_unavailable")?;
        (git.branch, git.head, Some(changes), None)
    } else {
        let name = discovery::discover(repo.root)
            .ok()
            .and_then(|entries| entries.into_iter().find(|entry| entry.source == repo.root))
            .and_then(|entry| entry.name)
            .context("checkout_inspection_unavailable")?;
        // A jj snapshot would record the uncommitted edits, so read only
        // the workspace's last recorded commit.
        (None, jj_commit(repo.root), None, Some(name))
    };
    checkout.validate()?;
    Ok(json!({
        "workspace": checkout.id, "revision": revision, "vcs": repo.vcs,
        "branch": branch, "jj_workspace": name,
        "commit": revision_id, "changes": changes
    }))
}

fn jj_commit(root: &Path) -> Option<String> {
    let mut command = Command::new("jj");
    command.arg("--repository").arg(root).args([
        "--ignore-working-copy",
        "--at-op=@",
        "--no-pager",
        "--color=never",
        "log",
        "-r",
        "@",
        "--no-graph",
        "--template",
        "commit_id",
    ]);
    let output = process::capture(&mut command, Duration::from_secs(2), 4096).ok()?;
    let id = String::from_utf8(output.stdout).ok()?;
    (output.status.success()
        && matches!(id.len(), 40 | 64)
        && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
    .then_some(id)
}
