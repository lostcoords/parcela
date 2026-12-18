//! Commands on one environment that is already registered: status, logs, URLs, recovery and
//! shutdown, tasks and context, and `browse`, which runs inside an environment as `$BROWSER`.
use super::{
    commands::{project, writable},
    output::{Output, status_diagnostics},
    render,
};
use anyhow::{Context, Result, ensure};
use parcela::{
    environment::lifecycle,
    state::context::ResolvedContext,
    state::registry::{Registry, Workspace},
};
use std::path::Path;

pub(super) fn recover(
    state: &Path,
    existing: Registry,
    workspace: &Workspace,
    detach: bool,
    out: Output,
) -> Result<i32> {
    let result = if detach {
        lifecycle::recover_detached(&existing, workspace)?
    } else {
        let session = existing
            .session(&workspace.id)?
            .context("no session to recover")?;
        drop(existing);
        parcela::environment::recovery::recover(&mut writable(state)?, workspace, &session, false)?
    };
    out.emit(&result, |style| render::recovered(&result, style))?;
    Ok(0)
}

pub(super) fn restart_service(
    registry: &Registry,
    workspace: &Workspace,
    service: &str,
    out: Output,
) -> Result<i32> {
    let result = lifecycle::restart_service(registry, workspace, service);
    let (value, code) = match result {
        Ok(value) => {
            parcela::state::private::mark_activity(&registry.runtime_path(workspace));
            (value, 0)
        }
        Err(error) => (
            serde_json::json!({"environment_id":workspace.id,"service":service,"restarted":false,"diagnostic":format!("{error:#}")}),
            1,
        ),
    };
    if code != 0 && out == Output::Human {
        anyhow::bail!("{}", value["diagnostic"].as_str().unwrap_or_default());
    }
    out.emit(&value, |style| {
        format!(
            "{} Restarted {service} in {} (PID {})",
            style.ok(),
            workspace.label,
            value["pid"]
        )
    })?;
    Ok(code)
}

pub(super) fn down(
    registry: &Registry,
    workspace: &Workspace,
    release_stale: Option<i64>,
    out: Output,
) -> Result<i32> {
    let result = match release_stale {
        Some(generation) => {
            parcela::environment::recovery::release_stale(registry, workspace, generation)?
        }
        None => lifecycle::down(registry, workspace)?,
    };
    let name = render::name(&serde_json::to_value(workspace)?);
    out.emit(&result, |style| render::down(&result, &name, style))?;
    Ok(0)
}

pub(super) fn status(registry: &Registry, workspace: &Workspace, out: Output) -> Result<i32> {
    let status = lifecycle::status_with_processes(registry, workspace)?;
    if out == Output::Human {
        status_diagnostics(std::slice::from_ref(&status));
    }
    out.emit(&status, |style| render::status(&status, style))?;
    Ok(0)
}

/// The last `tail` lines of each process, prefixed with its name unless one `service` is asked.
pub(super) fn logs(
    registry: &Registry,
    workspace: &Workspace,
    service: Option<&str>,
    tail: usize,
) -> Result<i32> {
    use std::io::Write;
    let logs = lifecycle::logs(registry, workspace, service, tail)?;
    let mut out = std::io::stdout().lock();
    let paint = parcela::paint::Paint::stdout();
    let width = logs.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
    for (index, (name, lines)) in logs.iter().enumerate() {
        for line in lines {
            if service.is_some() {
                writeln!(out, "{line}")?;
            } else {
                writeln!(out, "{} {line}", paint.log_prefix(index, name, width))?;
            }
        }
    }
    Ok(0)
}

fn service_url(
    registry: &Registry,
    workspace: &Workspace,
    service: Option<&str>,
) -> Result<String> {
    match service {
        Some(service) => lifecycle::service_url(registry, workspace, service),
        None => lifecycle::url(registry, workspace),
    }
}

pub(super) fn url(
    registry: &Registry,
    workspace: &Workspace,
    service: Option<&str>,
) -> Result<i32> {
    println!("{}", service_url(registry, workspace, service)?);
    Ok(0)
}

pub(super) fn open(
    registry: &Registry,
    workspace: &Workspace,
    service: Option<&str>,
    out: Output,
) -> Result<i32> {
    let status = lifecycle::status(registry, workspace)?;
    ensure!(
        status["state"] != "stopped",
        "{} is not running; start it with `parcela up`",
        render::name(&status["workspace"])
    );
    let url = service_url(registry, workspace, service)?;
    // $BROWSER may carry arguments, like `firefox -P work`, so the shell splits it.
    let browser = std::env::var("BROWSER")
        .ok()
        .filter(|browser| !browser.is_empty());
    let name = browser.unwrap_or_else(|| {
        if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        }
        .into()
    });
    let opened = std::process::Command::new("/bin/sh")
        .args(["-c", &format!("{name} \"$1\""), "sh", &url])
        .status()
        .with_context(|| format!("run {name}"))?;
    ensure!(opened.success(), "{name} could not open {url}");
    parcela::state::private::mark_activity(&registry.runtime_path(workspace));
    out.emit(&serde_json::json!({ "url": url }), |style| {
        format!("Opened {}\n", style.url(&url))
    })?;
    Ok(0)
}

/// Start only this account's server on first use and issue a fresh dashboard ticket.
pub(super) fn ui(state: &Path, out: Output) -> Result<i32> {
    let registry = writable(state)?;
    let router =
        parcela::proxy::ensure_running(registry.state_path(), parcela::proxy::dashboard::HOST)?;
    ensure!(
        router.protocol == parcela::proxy::router::PROTOCOL,
        "the running proxy does not provide this dashboard; run `parcela server restart` to upgrade it"
    );
    let url = parcela::proxy::dashboard::login_url(state, &router)?;
    out.emit(&serde_json::json!({"url": url}), |_| format!("{url}\n"))?;
    Ok(0)
}

/// `parcela browse`, as an environment's `$BROWSER`: records what its processes ask to open.
pub(super) fn browse(targets: &[String], out: Output) -> Result<i32> {
    let runtime = std::env::var_os("PARCELA_RUNTIME_DIR")
        .context("parcela browse runs inside a Parcela environment, as its $BROWSER")?;
    let targets = targets
        .iter()
        .map(|target| parcela::proxy::opens::Target::parse(target))
        .collect::<Result<Vec<_>>>()?;
    let opens = targets
        .into_iter()
        .map(|target| parcela::proxy::opens::record(Path::new(&runtime), target))
        .collect::<Result<Vec<_>>>()?;
    out.emit(&serde_json::json!({"opens": opens}), |_| String::new())?;
    Ok(0)
}

pub(super) fn task(state: &Path, path: &Path, name: &str, args: &[String]) -> Result<i32> {
    let (source, manifest) = project(path)?;
    let registry = writable(state)?;
    let workspace = registry.current(&source, &manifest)?;
    parcela::environment::tasks::task(&registry, &manifest, &workspace, name, args)
}

pub(super) fn context(
    state: &Path,
    path: &Path,
    naming: super::args::Naming,
    id: Option<uuid::Uuid>,
    out: Output,
) -> Result<i32> {
    let (source, manifest) = project(path).map_err(|_| {
        anyhow::anyhow!(
            "cannot read a valid parcela.yaml here. Run `parcela doctor` in the project"
        )
    })?;
    let plan = ResolvedContext::inspect(state, &source, &manifest, &naming.into())?;
    if let Some(id) = id {
        ensure!(
            plan.workspace.id.as_deref() == Some(id.to_string().as_str()),
            "the selected registration changed. Check `parcela status`"
        );
    }
    let result = serde_json::to_value(plan)?;
    out.emit(&result, |style| render::context(&result, style))?;
    Ok(0)
}
