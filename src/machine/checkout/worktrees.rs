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
    project::{config, discovery},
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
            let source = config::find_manifest_root(&dir)?
                .filter(|p| repo.identity.is_none() || p.starts_with(repo.root))
                .unwrap_or_else(|| repo.root.to_owned());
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
                    rows.insert(path, Some(entry));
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
        if store.is_some() && checkout.repository.as_ref().map(|r| &r.store) == store {
            rows.entry(checkout.source.clone()).or_default();
        }
        paths.insert(&checkout.source, item);
        identities.insert(&checkout.identity, item);
    }
    let worktrees = rows.into_iter().map(|(path, entry)| {
        let registered = paths.get(&path).copied();
        let moved = checkout_identity(&path).ok()
            .and_then(|id| identities.get(&id).copied())
            .filter(|item| item.checkout.source != path);
        let item = registered.or(moved);
        let state = match (registered, moved) {
            (Some(_), Some(_)) => "conflict",
            (Some(item), None) => match item.checkout.state() {
                "verified" => "registered",
                state => state,
            },
            (None, Some(item)) if item.checkout.moved(&path).is_ok() => "moved",
            (None, Some(_)) => "unverified",
            (None, None) => unregistered(&path, entry.as_ref()),
        };
        let id = item.map(|i| i.checkout.id);
        let run = item.and_then(|i| i.lease);
        let vcs = item.map(|i| i.checkout.vcs.as_str()).or_else(|| repo.as_ref().map(|r| r.vcs));
        let next = match (state, id, run) {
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
            "root":entry.as_ref().map(|e| &e.source),
            "jj_workspace":entry.as_ref().and_then(|e| e.name.as_ref()),
            "git":entry.as_ref().and_then(|e| e.git.as_ref()), "next":next,
        })
    }).collect::<Vec<_>>();
    Ok(json!({"schema":1,"worktrees":worktrees,"warning":warning}))
}

fn unregistered(path: &Path, entry: Option<&discovery::Checkout>) -> &'static str {
    if entry.is_some_and(|e| !e.source.exists()) {
        return "missing";
    }
    if !path.exists() {
        return "unconfigured";
    }
    if checkout_identity(path).is_err() {
        return "unverified";
    }
    match path.join("parcela.yaml").symlink_metadata() {
        Ok(meta) if meta.is_file() => "unregistered",
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "unconfigured",
        _ => "unverified",
    }
}
