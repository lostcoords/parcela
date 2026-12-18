//! The read-only status of every registered environment, shared by the CLI overview and the
//! dashboard. Owner probes share a short budget; a missed reply reads as unknown.
use crate::{
    environment::lifecycle,
    project::config::Manifest,
    project::discovery,
    project::startup,
    proxy::frontdoor::FrontDoor,
    state::registry::{Registry, Role, Workspace},
};
use anyhow::Result;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Serialize)]
pub struct Inventory {
    pub runtime_verified: bool,
    pub workspaces: Vec<Value>,
    pub unregistered: Vec<Value>,
}

/// How long one owner has to answer. Owners are asked at once, so a slow one delays only itself.
const OWNER_BUDGET: Duration = Duration::from_millis(1500);

/// A read-only inventory. Every owner is asked at the same time; missed replies stay unknown.
pub fn collect(state: &Path, path: Option<&Path>) -> Result<Inventory> {
    let registry = Registry::open(state, false)?;
    let mut rows = Vec::new();
    let workspaces = registry
        .as_ref()
        .map(|registry| registry.list(None))
        .transpose()?
        .unwrap_or_default();
    if let Some(registry) = &registry {
        // Each thread reads through its own connection; SQLite connections are not shared.
        let statuses: Vec<Result<Value>> = std::thread::scope(|scope| {
            let asks: Vec<_> = workspaces
                .iter()
                .map(|workspace| {
                    scope.spawn(move || {
                        let registry = Registry::open(state, false)?
                            .ok_or_else(|| anyhow::anyhow!("registry disappeared"))?;
                        lifecycle::inventory_status(&registry, workspace, OWNER_BUDGET)
                    })
                })
                .collect();
            asks.into_iter()
                .map(|ask| {
                    ask.join()
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("inventory probe panicked")))
                })
                .collect()
        });
        for (workspace, status) in workspaces.iter().zip(statuses) {
            let mut row = status?;
            let mut urls = serde_json::Map::new();
            for (service, host) in registry.hosts(&workspace.id)? {
                let url = row["live"]["endpoints"][&service]["public_url"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or(FrontDoor::load(state)?.url(&host));
                urls.insert(service, json!(url));
            }
            row["urls"] = json!(urls);
            rows.push(row);
        }
    }
    let unregistered = collect_checkouts(state, registry.as_ref(), path, &workspaces, &mut rows);
    let runtime_verified =
        !rows.is_empty() && rows.iter().all(|row| row["live_health_verified"] == true);
    Ok(Inventory {
        runtime_verified,
        workspaces: rows,
        unregistered,
    })
}

impl Inventory {
    pub fn prioritize(&mut self, path: &Path) {
        let source = crate::project::config::locate(path).ok();
        let project = source
            .as_ref()
            .and_then(|source| Manifest::load(&source.join("parcela.yaml")).ok())
            .map(|manifest| manifest.project.id);
        for row in self.workspaces.iter_mut().chain(&mut self.unregistered) {
            row["current"] = json!(
                source
                    .as_ref()
                    .is_some_and(|source| row["workspace"]["source"].as_str() == source.to_str())
            );
        }
        let key = |row: &Value| {
            (
                row["workspace"]["project_id"].as_str() != project.as_deref(),
                row["workspace"]["project_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                row["current"] != true,
                row["workspace"]["label"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
        };
        self.workspaces.sort_by_key(key);
        self.unregistered.sort_by_key(key);
    }
}

fn collect_checkouts(
    state: &Path,
    registry: Option<&Registry>,
    path: Option<&Path>,
    workspaces: &[Workspace],
    rows: &mut [Value],
) -> Vec<Value> {
    // Different clones can use the same project ID. Deduplicate by worktree roots, so
    // one worktree list serves every linked checkout and registered Git summary.
    let mut checkouts = BTreeMap::new();
    let mut inspected = BTreeSet::new();
    let mut unregistered = Vec::new();
    let mut scan = |source: &Path, project: Option<&str>| {
        let root = discovery::root(source);
        if inspected.contains(source)
            || (project.is_none()
                && root
                    .is_none_or(|root| root.join(".jj").is_dir() || checkouts.contains_key(root)))
        {
            return;
        }
        let inventory = match discovery::discover(source) {
            Ok(inventory) => inventory,
            Err(error) => {
                crate::paint::Paint::note(&format!(
                    "cannot list this project's other checkouts: {error:#}"
                ));
                return;
            }
        };
        // A monorepo may have a different parcela.yaml for each subdirectory.
        // Project the same relative path into each sibling, never a symlink
        // pointing at another checkout or outside the repository.
        let relative = source
            .strip_prefix(root.unwrap_or(source))
            .expect("ancestor");
        for checkout in inventory {
            let Ok(root) = checkout.source.canonicalize() else {
                continue;
            };
            checkouts.insert(root.clone(), checkout.git);
            let source = if relative.as_os_str().is_empty() {
                root
            } else {
                root.join(relative)
            };
            if !inspected.insert(source.clone())
                || !source.canonicalize().is_ok_and(|p| p == source)
            {
                continue;
            }
            if let Some(project) = project
                && !workspaces
                    .iter()
                    .any(|workspace| workspace.source == source)
            {
                match discovered(state, registry, &source, project) {
                    Ok(Some(row)) => unregistered.push(row),
                    Ok(None) => (),
                    Err(error) => {
                        crate::paint::Paint::note(&format!("cannot list this checkout: {error:#}"))
                    }
                }
            }
        }
    };
    if let Some(path) = path
        && let Ok(source) = crate::project::config::locate(path)
        && let Ok(manifest) = Manifest::load(&source.join("parcela.yaml"))
    {
        scan(&source, Some(&manifest.project.id));
    }
    for workspace in workspaces {
        if !workspace.source.is_dir() {
            continue;
        }
        if path.is_some() {
            // CLI overviews list unregistered siblings of the current checkout only.
            scan(&workspace.source, None);
        } else if Manifest::load(&workspace.source.join("parcela.yaml"))
            .is_ok_and(|manifest| manifest.project.id == workspace.project_id)
        {
            scan(&workspace.source, Some(&workspace.project_id));
        }
    }
    for row in rows.iter_mut().chain(&mut unregistered) {
        add_vcs(row, &checkouts);
    }
    unregistered
}

fn add_vcs(row: &mut Value, checkouts: &BTreeMap<PathBuf, Option<discovery::GitHead>>) {
    if row["source_exists"] != false
        && let Some(source) = row["workspace"]["source"].as_str()
        && let Some(root) = discovery::root(Path::new(source))
    {
        let jj = root.join(".jj").is_dir();
        if !jj && let Some(Some(git)) = checkouts.get(root) {
            row["git"] = json!(git);
        }
        if row["workspace"]["vcs"].is_null() {
            row["workspace"]["vcs"] = json!(if jj { "jj" } else { "git" });
        }
    }
}

/// Name and URL that up would give an unregistered sibling. Registers nothing.
fn discovered(
    state: &Path,
    registry: Option<&Registry>,
    source: &Path,
    project: &str,
) -> Result<Option<Value>> {
    let Ok(manifest) = Manifest::load(&source.join("parcela.yaml")) else {
        return Ok(None);
    };
    if manifest.project.id != project {
        return Ok(None);
    }
    let Ok(identity) = startup::Request::default().resolve(registry, &manifest, source) else {
        return Ok(None);
    };
    let hostname = manifest.hostname(identity.role == Role::Primary, &identity.label)?;
    let front_door = FrontDoor::load(state)?;
    Ok(Some(json!({
        "workspace": {"project_id": manifest.project.id, "source": source, "role": identity.role, "label": identity.label, "hostname": hostname},
        "url": front_door.url(&hostname),
        "state": "not started",
        "urls": manifest.service_hosts(&hostname)?.into_iter().map(|(name, host)| (name, front_door.url(&host))).collect::<std::collections::BTreeMap<_, _>>(),
    })))
}
