//! Explicit, read-only checkout review. No discovery during dashboard polling.
//! Return only the selected checkout's identity and aggregate change counts.
use super::Repository;
use crate::{
    machine::account::catalog::Item,
    project::{discovery, review::GitReview},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub(in crate::machine) fn inspect(item: &Item, revision: i64) -> Result<Value> {
    ensure!(revision == item.revision, "workspace_changed");
    let checkout = &item.checkout;
    checkout.validate()?;
    let repo = Repository::locate(&checkout.source)?;
    ensure!(matches!(repo.vcs, "git" | "jj"), "not_a_repository");
    ensure!(
        repo.vcs == checkout.vcs && repo.identity == checkout.repository,
        "workspace_changed"
    );
    let selected = || {
        discovery::dashboard(repo.root, repo.vcs)
            .ok()?
            .entries
            .into_iter()
            .find(|entry| entry.source == repo.root)
    };
    // Leave VCS diagnostics and unrelated paths on the host.
    let (branch, revision_id, changes, name) = if repo.vcs == "git" {
        let (changes, git) = GitReview::snapshot(repo.root);
        // An unavailable status (e.g. a configured filter) has no counts.
        // Still show the revision if the read-only inventory is available.
        let git = git
            .or_else(|| selected()?.git)
            .context("git_head_unavailable")?;
        (git.branch, git.head, Some(changes), None)
    } else {
        let entry = selected().context("checkout_inspection_unavailable")?;
        (None, entry.jj_commit, None, entry.name)
    };
    checkout.validate()?;
    Ok(json!({
        "workspace": checkout.id, "revision": revision, "vcs": repo.vcs,
        "branch": branch, "jj_workspace": name,
        "commit": revision_id, "changes": changes
    }))
}
