//! Join a read-only VCS listing to the account's registrations. The CLI can
//! do this without an agent. The dashboard can only select an existing ID.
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
    state::workspace::checkout_identity,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

const DASHBOARD_ROWS: usize = 128;
const DASHBOARD_BYTES: usize = 240 * 1024;

pub fn worktrees(account: &Account, target: Target) -> Result<Value> {
    inventory(target, &Catalog::registrations(account)?)
}

pub(in crate::machine) fn inspect_worktrees(
    item: &Item,
    revision: i64,
    items: &[Item],
) -> Result<Value> {
    let checkout = &item.checkout;
    ensure!(
        revision == item.revision && items.contains(item),
        "workspace_changed"
    );
    ensure!(
        matches!(checkout.vcs.as_str(), "git" | "jj"),
        "not_a_repository"
    );
    checkout.validate()?;
    let mut view = collect(Target::Id(checkout.id), items, true)?;
    checkout.validate()?;
    view["workspace"] = json!(checkout.id);
    view["revision"] = json!(revision);
    view["vcs"] = json!(checkout.vcs);
    Ok(view)
}

#[derive(Default)]
enum Listing {
    #[default]
    Unlisted,
    Listed(discovery::Checkout),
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
        Listing::Listed(entry)
    } else {
        Listing::Invalid("unverified")
    }
}

pub(super) fn inventory(target: Target, items: &[Item]) -> Result<Value> {
    collect(target, items, false)
}

fn collect(target: Target, items: &[Item], dashboard: bool) -> Result<Value> {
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
        let discovered = if dashboard {
            let checkout = &selected.context("unknown_workspace")?.checkout;
            ensure!(
                repo.vcs == checkout.vcs && repo.identity == checkout.repository,
                "workspace_changed"
            );
            discovery::dashboard(repo.root, repo.vcs).map(|view| {
                if view.incomplete {
                    warning = Some(
                        "The VCS list is incomplete. Some checkout paths could not be read.".into(),
                    );
                }
                view.entries
            })
        } else {
            discovery::discover(&source)
        };
        match discovered {
            Ok(checkouts) => {
                for entry in checkouts {
                    let path = if relative.as_os_str().is_empty() {
                        entry.source.clone()
                    } else {
                        entry.source.join(relative)
                    };
                    rows.entry(path)
                        .and_modify(|e| *e = Listing::Invalid("conflict"))
                        .or_insert(Listing::Listed(entry));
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
    // Resolve duplicates before limiting the browser view. Always include
    // the selected path first and bound both filesystem probes and payload.
    let first = dashboard.then(|| rows.remove_entry(&source)).flatten();
    let mut worktrees = Vec::new();
    let mut remaining = DASHBOARD_BYTES;
    for (path, entry) in first.into_iter().chain(rows) {
        let listing = match (entry, repo.as_ref()) {
            (Listing::Listed(entry), Some(repo)) => listing(repo, &path, entry),
            (entry, _) => entry,
        };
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
            Listing::Listed(entry)
                if matches!(
                    state,
                    "registered" | "moved" | "unregistered" | "unconfigured"
                ) =>
            {
                Some(entry)
            }
            _ => None,
        };
        let mut row = row(&path, state, item, entry.as_ref(), kind);
        if dashboard {
            row["revision"] = json!(item.map(|i| i.revision));
            // Select only a verified row from this listing. A browser can
            // return this opaque choice, never an arbitrary checkout path.
            if state == "unregistered"
                && let Some(entry) = entry.as_ref()
            {
                row["selection"] = json!(crate::machine::policy::digest(&serde_json::to_vec(&(
                    &path,
                    checkout_identity(&path)?,
                    &entry.git,
                    &entry.name,
                    &entry.jj_commit,
                ))?));
            }
            row["jj_commit"] = json!(entry.and_then(|e| e.jj_commit));
            if !matches!(
                row["state"].as_str(),
                Some("registered" | "unregistered" | "unconfigured")
            ) {
                row["next"] = Value::Null;
            }
            let bytes = serde_json::to_vec(&row)?.len() + 1;
            if worktrees.len() >= DASHBOARD_ROWS || bytes > remaining {
                let previous = warning.map_or_else(String::new, |reason| format!("{reason} "));
                warning = Some(format!(
                    "{previous}This list is too large to display in full. Check it on the host."
                ));
                break;
            }
            remaining -= bytes;
        }
        worktrees.push(row);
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
