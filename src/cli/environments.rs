use super::{args::Create, commands::project, output::Output};
use anyhow::{Context, Result, ensure};
use parcela::{
    project::checkout::{self, StartPoint},
    project::config::Manifest,
    project::snapshots::{self, Snapshot},
    project::startup,
    state::registry::Registry,
};
use serde_json::json;
use std::path::Path;

pub fn create(state: &Path, path: &Path, options: Create, out: Output) -> Result<i32> {
    let no_share = options.sharing.no_share;
    let sharing = options.up.then(|| options.sharing.request()).transpose()?;
    let name = options.name.as_str();
    let from = options.from.as_deref();
    let revision = options.revision.as_deref();
    let start = match (options.branch.as_deref(), options.new_branch.as_deref()) {
        (Some(branch), _) => StartPoint::Branch(branch),
        (_, Some(branch)) => StartPoint::NewBranch { branch, revision },
        _ => StartPoint::Revision(revision),
    };
    let (source, manifest) = project(path)?;
    manifest.hostname(false, name)?;
    if let Some(registry) = Registry::open(state, false)? {
        ensure!(
            !registry
                .list(Some(&manifest.project.id))?
                .iter()
                .any(|workspace| workspace.label == name),
            "environment {name} is already registered; select it with --workspace or choose a new name"
        );
    }
    let snapshot = from
        .map(|name| Snapshot::open(state, &manifest, name))
        .transpose()?;
    let checkout = checkout::create(&source, options.directory.as_deref(), name, start)?;
    let (workspace, registry, created_manifest) = (|| -> Result<_> {
        let created_manifest = Manifest::load(&checkout.source.join("parcela.yaml"))?;
        ensure!(
            created_manifest.project.id == manifest.project.id,
            "new checkout belongs to a different project"
        );
        let mut registry = Registry::open(state, true)?.context("cannot create registry")?;
        let identity = startup::Request {
            name: Some(name.into()),
            primary: false,
        }
        .resolve(Some(&registry), &created_manifest, &checkout.source)?;
        let workspace = registry.adopt(
            &created_manifest,
            &checkout.source,
            identity.role,
            &identity.label,
        )?;
        Ok((workspace, registry, created_manifest))
    })()
    .with_context(|| {
        format!(
            "checkout was retained at {}; registration failed; no services started",
            checkout.root.display()
        )
    })?;
    if let Some(snapshot) = snapshot {
        snapshot
            .restore(&registry, &created_manifest, &workspace)
            .with_context(|| {
                format!(
                    "checkout and environment {} were retained at {}; no services started",
                    workspace.id,
                    checkout.root.display()
                )
            })?;
    }
    if let Some(sharing) = sharing {
        let mut result = super::start::start_created(
            &registry, &workspace, created_manifest, sharing, no_share, options.expires_at_unix_ms,
        ).with_context(|| format!(
            "startup failed; checkout retained at {}. Inspect with parcela --workspace {} status",
            checkout.root.display(), workspace.id
        ))?;
        result["state"] = result["live"]["state"].clone();
        result["checkout"] = json!(checkout);
        result["restored_from"] = json!(from);
        out.emit(&result, |style| {
            format!(
                "Created {name} at {} ({})\n{}",
                checkout.source.display(),
                checkout.vcs,
                super::render::started(&result, style)
            )
        })?;
        return Ok(0);
    }
    out.emit(&json!({"checkout": checkout, "workspace": workspace, "restored_from": from, "state": "stopped"}), |_| {
        format!("Created {name} at {} ({})\nNext step: parcela --workspace {} up --detach\n", checkout.source.display(), checkout.vcs, workspace.id)
    })?;
    Ok(0)
}

pub fn snapshot(
    registry: &Registry,
    manifest: &Manifest,
    workspace: &parcela::state::registry::Workspace,
    name: &str,
    out: Output,
) -> Result<i32> {
    let info = snapshots::save(registry, manifest, workspace, name)?;
    out.emit(&json!({"snapshot": info}), |_| {
        format!("Saved snapshot {name} at {}\n", info.path.display())
    })?;
    Ok(0)
}

pub fn restore(
    registry: &Registry,
    manifest: &Manifest,
    workspace: &parcela::state::registry::Workspace,
    name: &str,
    out: Output,
) -> Result<i32> {
    Snapshot::open(registry.state_path(), manifest, name)?
        .restore(registry, manifest, workspace)?;
    out.emit(
        &json!({"restored_from": name, "workspace": workspace, "state": "stopped"}),
        |_| {
            format!(
                "Restored {name} into {}\nNext step: parcela --workspace {} up --detach\n",
                workspace.source.display(),
                workspace.id
            )
        },
    )?;
    Ok(0)
}
