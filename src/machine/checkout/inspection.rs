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
    let selected = discovery::discover(repo.root)
        .ok()
        .and_then(|entries| entries.into_iter().find(|entry| entry.source == repo.root))
        .context("checkout_inspection_unavailable")?;
    let (revision_id, changes) = if repo.vcs == "git" {
        let git = selected.git.as_ref().context("git_head_unavailable")?;
        (git.head.clone(), GitReview::inspect(repo.root, true, true))
    } else {
        // Record only the last snapshot. Reading a jj working copy to
        // discover uncommitted edits would itself create a new snapshot.
        (jj_commit(repo.root), None)
    };
    checkout.validate()?;
    Ok(json!({
        "workspace": checkout.id, "revision": revision, "vcs": repo.vcs,
        "branch": selected.git.and_then(|git| git.branch), "jj_workspace": selected.name,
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
