//! `parcela autostart`: start environments left running again at login.
use super::args::AutostartCommand;
use super::output::Output;
use anyhow::{Result, ensure};
use parcela::{
    environment::{autostart, lifecycle},
    project::config::Manifest,
    state::registry::Registry,
};
use serde_json::json;
use std::path::Path;

pub(super) fn run(state: &Path, command: AutostartCommand, out: Output) -> Result<i32> {
    match command {
        AutostartCommand::Enable => {
            autostart::enable(state)?;
            report(state, out)
        }
        AutostartCommand::Disable => {
            autostart::disable()?;
            report(state, out)
        }
        AutostartCommand::Status => report(state, out),
        AutostartCommand::Run => start(state, out),
    }
}

fn report(state: &Path, out: Output) -> Result<i32> {
    let enabled = autostart::enabled();
    let pending = match Registry::open(state, false)? {
        Some(registry) => autostart::pending(&registry)?.len(),
        None => 0,
    };
    let location = autostart::location()?;
    let value = json!({"enabled": enabled, "location": location, "pending": pending});
    out.emit(&value, |style| {
        if enabled {
            format!(
                "{} Autostart enabled\n{}\n",
                style.ok(),
                style.dim("Environments left running start again at login.")
            )
        } else {
            format!(
                "Autostart disabled\n{}\n",
                style.dim("Turn it on with `parcela autostart enable`.")
            )
        }
    })?;
    Ok(0)
}

fn restore(registry: &Registry, pending: &autostart::Pending) -> Result<()> {
    let workspace = &pending.workspace;
    let request = pending.request(registry)?;
    let mut manifest = Manifest::load(&workspace.source.join("parcela.yaml"))?;
    ensure!(
        registry.current(&workspace.source, &manifest)?.id == workspace.id,
        "workspace changed since login"
    );
    if lifecycle::orphaned(registry, workspace)?.is_some() {
        if !manifest.services.is_empty() {
            parcela::proxy::ensure_running(registry.state_path(), &workspace.hostname)?;
        }
        lifecycle::recover_detached(registry, workspace)?;
    } else {
        parcela::project::compose::resolve(&mut manifest, &workspace.source)?;
        super::start::start_pinned(registry, workspace, &manifest, &request, None, None)?;
    }
    Ok(())
}

/// Use the pinned detached startup path. Passing the old flags to a new
/// `up` process would merge in defaults again after checking the policy.
fn start(state: &Path, out: Output) -> Result<i32> {
    let mut results = Vec::new();
    let mut failed = false;
    if let Some(registry) = Registry::open(state, false)? {
        for pending in autostart::pending(&registry)? {
            let id = &pending.workspace.id;
            let result = restore(&registry, &pending);
            if let Err(error) = &result {
                eprintln!("parcela: skipping {id}: {error:#}");
                failed = true;
            }
            results.push(json!({"workspace": id, "started": result.is_ok()}));
        }
    }
    let value = json!({ "environments": results });
    out.emit(&value, |style| {
        results
            .iter()
            .map(|result| {
                let id = result["workspace"].as_str().unwrap_or_default();
                if result["started"] == true {
                    format!("{} Started {id}\n", style.ok())
                } else {
                    format!("Failed to start {id}\n")
                }
            })
            .collect()
    })?;
    Ok(i32::from(failed))
}
