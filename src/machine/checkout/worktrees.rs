//! A repository snapshot from the caller's shell. No account agent, VCS
//! refresh, manifest evaluation, or write access to the registry is needed.
use super::Repository;
use crate::{
    machine::{
        account::{
            Target,
            catalog::{Catalog, Item},
        },
        policy::Account,
    },
    project::{checkout::native_project_root, discovery},
    state::registry::checkout_identity,
};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

pub fn worktrees(account: &Account, target: Target) -> Result<Value> {
    inventory(target, &Catalog::registrations(account)?)
}

#[derive(Default)]
enum Listing {
    #[default]
    Unlisted,
    Verified(discovery::Checkout),
    Invalid(&'static str),
}

/// A Git or jj listing can survive deletion of the checkout. Check the
/// actual nested project path before attaching metadata or suggesting up.
fn listing(repo: &Repository<'_>, path: &Path, entry: discovery::Checkout) -> Listing {
    if path
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return Listing::Invalid("missing");
    }
    let verified = checkout_identity(path).is_ok_and(|id| id.starts_with("born:"))
        && Repository::locate(path)
            .is_ok_and(|actual| actual.root == entry.source && repo.includes(&actual))
        && native_project_root(path).is_ok_and(|project| project.is_none_or(|dir| dir == path));
    if verified {
        Listing::Verified(entry)
    } else {
        Listing::Invalid("unverified")
    }
}

pub(super) fn inventory(target: Target, items: &[Item]) -> Result<Value> {
    let (source, selected) = match target {
        Target::Id(id) => {
            let item = items
                .iter()
                .find(|item| item.checkout.id == id)
                .context("unknown_workspace")?;
            (item.checkout.source.clone(), Some(item))
        }
        Target::Path(dir) => {
            let repo = Repository::locate(&dir)?;
            let source = native_project_root(&dir)?.unwrap_or_else(|| repo.root.to_owned());
            (source, None)
        }
    };
    // Never ask a replacement checkout to supply inventory for a selected ID.
    let valid = selected.is_none_or(|item| item.checkout.validate().is_ok());
    let repo = valid.then(|| Repository::locate(&source)).transpose()?;
    let store = repo
        .as_ref()
        .and_then(|r| r.identity.as_ref())
        .or_else(|| selected?.checkout.repository.as_ref())
        .map(|r| &r.store);
    let kind = repo
        .as_ref()
        .map(|r| r.vcs)
        .or_else(|| selected.map(|item| item.checkout.vcs.as_str()));
    let belongs = |item: &Item| {
        Some(item.checkout.vcs.as_str()) == kind
            && item.checkout.repository.as_ref().map(|r| &r.store) == store
    };
    let mut rows = BTreeMap::new();
    let mut warning = None;
    if let Some(repo) = &repo {
        let relative = source.strip_prefix(repo.root)?;
        match discovery::discover(&source) {
            Ok(checkouts) => {
                for entry in checkouts {
                    let path = if relative.as_os_str().is_empty() {
                        entry.source.clone()
                    } else {
                        entry.source.join(relative)
                    };
                    let row = listing(repo, &path, entry);
                    rows.entry(path)
                        .and_modify(|e| *e = Listing::Invalid("conflict"))
                        .or_insert(row);
                }
            }
            Err(_) => {
                warning = Some(format!(
                    "{} inventory unavailable. Showing the selected path and registered checkouts only.",
                    repo.vcs
                ))
            }
        }
    } else {
        warning = Some("Checkout missing or replaced. Run parcela status --worktrees from a current checkout to find moves.".to_owned());
    }
    rows.entry(source.clone()).or_default();
    let mut paths = HashMap::new();
    let mut identities = HashMap::new();
    for item in items {
        let checkout = &item.checkout;
        if store.is_some() && belongs(item) {
            rows.entry(checkout.source.clone()).or_default();
        }
        paths.insert(&checkout.source, item);
        identities.insert(&checkout.identity, item);
    }
    let mut worktrees = Vec::with_capacity(rows.len());
    for (path, listing) in rows {
        let registered = paths.get(&path).copied();
        let moved = checkout_identity(&path)
            .ok()
            .and_then(|id| identities.get(&id).copied())
            .filter(|item| item.checkout.source != path);
        let foreign = registered.into_iter().chain(moved).any(|i| !belongs(i));
        let item = registered.or(moved).filter(|i| belongs(i));
        let state = match (&listing, registered, moved) {
            _ if foreign => "conflict",
            (Listing::Invalid(reason), _, _) => *reason,
            (_, Some(_), Some(_)) => "conflict",
            (_, Some(item), None) => match item.checkout.state() {
                "verified" => "registered",
                state => state,
            },
            (_, None, Some(item)) if item.checkout.moved(&path).is_ok() => "moved",
            (_, None, Some(_)) => "unverified",
            (_, None, None) => unregistered(&path),
        };
        let entry = match listing {
            Listing::Verified(entry)
                if matches!(
                    state,
                    "registered" | "moved" | "unregistered" | "unconfigured"
                ) =>
            {
                Some(entry)
            }
            _ => None,
        };
        worktrees.push(row(&path, state, item, entry.as_ref(), kind));
    }
    Ok(json!({"schema":1,"worktrees":worktrees,"warning":warning}))
}

fn row(
    path: &Path,
    state: &str,
    item: Option<&Item>,
    entry: Option<&discovery::Checkout>,
    kind: Option<&str>,
) -> Value {
    let id = item.map(|i| i.checkout.id);
    let run = item.and_then(|i| i.lease);
    let vcs = item.map(|i| i.checkout.vcs.as_str()).or(entry.and(kind));
    let state = if item.is_some_and(|i| i.retiring) {
        "retirement_pending"
    } else {
        state
    };
    let next = match (state, id, run) {
        ("retirement_pending", _, _) => "Finish retirement in the dashboard".into(),
        ("moved", Some(id), Some(run)) => format!("parcela -w {id} down --if-run {run}"),
        ("moved", Some(id), None) => format!("parcela -w {id} reconnect PATH"),
        (_, Some(id), _) => format!("parcela -w {id} status"),
        ("unregistered", None, _) => "Review the checkout, then run parcela up there.".into(),
        ("unconfigured", None, _) => "Review the checkout, then run parcela init there.".into(),
        _ => "Inspect this checkout in its version control tool.".into(),
    };
    json!({
        "path":path, "state":state, "workspace":id, "active":run.is_some(), "run":run, "vcs":vcs,
        "registered_path": item.map(|i| &i.checkout.source),
        "name":item.map(|i| &i.checkout.label), "project":item.map(|i| &i.checkout.project_id),
        "root":entry.map(|e| &e.source),
        "jj_workspace":entry.and_then(|e| e.name.as_ref()),
        "git":entry.and_then(|e| e.git.as_ref()), "next":next,
    })
}

fn unregistered(path: &Path) -> &'static str {
    if !checkout_identity(path).is_ok_and(|id| id.starts_with("born:")) {
        return "unverified";
    }
    match path.join("parcela.yaml").symlink_metadata() {
        Ok(meta) if meta.is_file() => "unregistered",
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "unconfigured",
        _ => "unverified",
    }
}
