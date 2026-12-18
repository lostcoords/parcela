//! Client-side local lifecycle commands. Effects go through the live owner, never saved PIDs.
use crate::{
    environment::control::{self, Action, LiveState, LiveStatus},
    environment::recovery::{Advice, can_adopt},
    process::{OwnedChild, Signals},
    proxy::frontdoor::FrontDoor,
    state::private,
    state::registry::{Registry, Session, SessionStatus, Workspace},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    time::{Duration, Instant},
};

pub fn status(registry: &Registry, workspace: &Workspace) -> Result<Value> {
    Ok(status_and_services(registry, workspace, Duration::from_secs(6))?.0)
}

/// The status, plus the process list when the owner sent one with it.
fn status_and_services(
    registry: &Registry,
    workspace: &Workspace,
    timeout: Duration,
) -> Result<(Value, Option<Value>)> {
    let recorded = registry.session(&workspace.id)?;
    let mut live = None;
    let mut services = None;
    let mut error = None;
    let mut recovery = None;
    let mut state = "stopped";
    if let Some(session) = &recorded
        && session.status != SessionStatus::Stopped
    {
        state = "unknown";
        let path = registry.runtime_path(workspace);
        match control::request_with_timeout(&path, session, Action::Status, timeout).and_then(
            |mut value| {
                services = value.get_mut("services").map(Value::take);
                Ok(serde_json::from_value::<LiveStatus>(value)?)
            },
        ) {
            Ok(value) => {
                state = match value.state {
                    LiveState::Ready => "ready",
                    LiveState::Unhealthy => "unhealthy",
                    LiveState::Starting => "starting",
                    LiveState::Stopping => "stopping",
                };
                live = Some(value);
            }
            Err(failure) => {
                // An empty process tree can still owe stop commands. Only the registry's
                // stopped state releases leases and permits a snapshot or restore.
                if let Ok(record) = crate::environment::record::Record::read(&path, session)
                    && let Some(advice) = Advice::interrupted(&path, session, &record)
                        .unwrap_or(Some(Advice::Inspect))
                {
                    state = "interrupted";
                    recovery = Some(advice);
                    error = Some(advice.diagnostic(&record));
                } else {
                    error = Some(format!("{failure:#}"));
                }
            }
        }
    }
    let mut status = json!({"workspace": workspace, "url": optional_url(registry, workspace)?, "source_exists": registry.check_source(workspace).is_ok(), "recorded_session": recorded,
        "state": state, "live_health_verified": live.is_some(), "live": live, "diagnostic": error});
    if let Some(advice) = recovery {
        status["recovery"] = json!(advice);
    }
    Ok((status, services))
}

/// One environment's status plus `processes`: every service, hook and worker of the run with its
/// `name`, `state` and `pid` (null when not running). The list is empty unless a live owner answers.
pub fn status_with_processes(registry: &Registry, workspace: &Workspace) -> Result<Value> {
    let mut status = inventory_status(registry, workspace, Duration::from_secs(6))?;
    if status["source_exists"] == true
        && let Some(git) = crate::project::discovery::git_at(&workspace.source)
    {
        status["git"] = json!(git);
    }
    Ok(status)
}

/// Live status with process details, without invoking Git. The timeout applies per owner request.
pub fn inventory_status(
    registry: &Registry,
    workspace: &Workspace,
    timeout: Duration,
) -> Result<Value> {
    let (mut status, services) = status_and_services(registry, workspace, timeout)?;
    let mut processes = Vec::new();
    if status["live_health_verified"] == true && status["recorded_session"]["kind"] == "up" {
        // Owners from releases before the list came with the status still answer separately.
        let listed = match services {
            Some(services) => Ok(json!({ "services": services })),
            None => control::request_with_timeout(
                &registry.runtime_path(workspace),
                &serde_json::from_value(status["recorded_session"].clone())?,
                Action::Services,
                timeout,
            ),
        };
        match listed {
            Ok(listed) => {
                processes = listed["services"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|process| {
                        json!({
                            "name": process["name"],
                            "restartable": process["restartable"]==true,
                            "state": process["status"].as_str().map(str::to_ascii_lowercase),
                            "pid": process["pid"].as_u64().filter(|pid| *pid > 0),
                        })
                    })
                    .collect();
            }
            Err(error) => {
                status["diagnostic"] = json!(format!("process list unavailable: {error:#}"))
            }
        }
    }
    status["processes"] = json!(processes);
    Ok(status)
}

/// Ask only the authenticated owner of this run. A missing or older owner
/// must never turn a targeted request into a whole-environment restart.
pub fn restart_service(registry: &Registry, workspace: &Workspace, service: &str) -> Result<Value> {
    registry.check_source(workspace)?;
    let session = registry.session(&workspace.id)?.context("no active run")?;
    ensure!(
        session.kind == "up"
            && matches!(
                session.status,
                SessionStatus::Ready | SessionStatus::Starting
            ),
        "restart SERVICE requires an active environment started with parcela up"
    );
    let path = registry.runtime_path(workspace);
    let record = crate::environment::record::Record::read(&path, &session)?;
    control::request_with_timeout(
        &path,
        &session,
        Action::RestartService {
            service: service.into(),
        },
        Duration::from_secs(record.manifest.readiness_timeout_seconds.saturating_add(45)),
    )
}

pub fn down(registry: &Registry, workspace: &Workspace) -> Result<Value> {
    let Some(session) = registry.session(&workspace.id)? else {
        return Ok(
            json!({"environment_id": workspace.id, "state": "stopped", "already_stopped": true}),
        );
    };
    down_run(registry, workspace, session)
}

/// Use the session that passed the caller's checks, even if another run starts meanwhile.
pub fn down_run(registry: &Registry, workspace: &Workspace, session: Session) -> Result<Value> {
    ensure!(
        session.environment_id == workspace.id,
        "session belongs to a different environment"
    );
    if session.status == SessionStatus::Stopped {
        return Ok(
            json!({"environment_id": workspace.id, "state": "stopped", "already_stopped": true}),
        );
    }
    let path = registry.runtime_path(workspace);
    let finish_stop = || -> Result<Value> {
        let mut writer =
            Registry::open(registry.state_path(), true)?.context("registry missing")?;
        crate::environment::recovery::recover(&mut writer, workspace, &session, true)
    };
    let owner_died = || {
        crate::environment::record::Record::read(&path, &session)
            .is_ok_and(|record| !record.owner.alive())
    };
    if session.status != SessionStatus::Stopping
        && let Err(error) = control::request(&path, &session, Action::Stop)
    {
        let current = current_session(registry, &session)?;
        if current.status == SessionStatus::Starting
            && path.join("owner.lock").exists()
            && let Some(lock) = private::Lock::try_acquire(&path.join("owner.lock"))?
        {
            let mut writer =
                Registry::open(registry.state_path(), true)?.context("registry missing")?;
            if crate::environment::recovery::converge_crashed_session(
                &mut writer,
                workspace,
                &lock,
            )? {
                return Ok(
                    json!({"environment_id": workspace.id, "generation": session.generation, "state": "stopped", "already_stopped": false}),
                );
            }
        }
        if current.status != SessionStatus::Stopping && current.status != SessionStatus::Stopped {
            let evidence =
                crate::environment::record::Record::read(&path, &session).with_context(|| {
                    format!("{error:#}; authenticated recovery evidence unavailable")
                })?;
            ensure!(
                !evidence.owner.alive(),
                "owner still exists; retry the same generation after the pending command"
            );
            return finish_stop();
        }
    }
    if session.status == SessionStatus::Stopping && owner_died() {
        return finish_stop();
    }
    let budget = crate::environment::record::Record::read(&path, &session)
        .map_or(300, |record| record.manifest.shutdown_timeout_seconds);
    let deadline = Instant::now() + Duration::from_secs(budget + 10);
    loop {
        let current = registry
            .session(&workspace.id)?
            .context("session disappeared during stop")?;
        ensure!(
            current.token == session.token && current.generation == session.generation,
            "owner changed during stop; successor was not stopped"
        );
        if current.status == SessionStatus::Stopping && owner_died() {
            return finish_stop();
        }
        if current.status == SessionStatus::Interrupted {
            let reason = crate::environment::record::Record::read(&path, &current)
                .ok()
                .and_then(|record| record.diagnostic)
                .map(|reason| {
                    reason
                        .trim_start_matches("shutdown incomplete; ")
                        .to_owned()
                })
                .unwrap_or_else(|| "a process did not exit".into());
            // The owner records this just before it exits; once it has, `down` can retry at once.
            let released = Instant::now() + Duration::from_secs(5);
            while private::Lock::try_acquire(&path.join("owner.lock"))?.is_none()
                && Instant::now() < released
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            anyhow::bail!(
                "shutdown incomplete: {reason}; fix it if needed, then run parcela down again"
            );
        }
        if current.status == SessionStatus::Stopped
            && let Ok(_released) = private::Lock::acquire(&path.join("owner.lock"))
        {
            return Ok(
                json!({"environment_id": workspace.id, "generation": session.generation, "state": "stopped", "already_stopped": false}),
            );
        }
        ensure!(
            Instant::now() < deadline,
            "stop did not complete; ownership is unknown, no PID was signaled. Inspect owner logs"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The append-only log a detached owner writes, refused unless it is a private regular file.
fn owner_log(runtime: &std::path::Path) -> Result<(std::path::PathBuf, std::fs::File)> {
    private::directory(&runtime.join("log"))?;
    let path = runtime.join("log/owner.log");
    let log = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)?;
    let metadata = log.metadata()?;
    // SAFETY: getuid has no pointers or failure case.
    ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::getuid() }
            && metadata.mode() & 0o077 == 0,
        "owner log must be a private user-owned regular file"
    );
    Ok((path, log))
}

pub(super) fn check_stopped(
    registry: &Registry,
    workspace: &Workspace,
    expected: &Session,
) -> Result<()> {
    ensure!(
        expected.environment_id == workspace.id
            && current_session(registry, expected)?.status == SessionStatus::Stopped,
        "the reviewed run changed; check parcela status"
    );
    registry.check_source(workspace)
}

pub fn detached(
    registry: &Registry,
    workspace: &Workspace,
    manifest: &crate::project::config::Manifest,
    plan: super::launch::Plan<'_>,
) -> Result<Value> {
    let super::launch::Plan {
        predecessor,
        restart_slot: _restart_slot,
        expires_at_unix_ms,
        force_setup,
        backend_port: port,
        timeout,
        share,
        tools,
        ..
    } = plan;
    let path = registry.runtime_path(workspace);
    private::directory(&path)?;
    let _launch = private::Lock::acquire(&path.join("launch.lock"))?;
    if predecessor.is_none()
        && let Some(owner) = private::Lock::try_acquire(&path.join("owner.lock"))?
    {
        let mut writer =
            Registry::open(registry.state_path(), true)?.context("registry missing")?;
        crate::environment::recovery::converge_crashed_session(&mut writer, workspace, &owner)?;
    }
    let previous = registry.session(&workspace.id)?;
    ensure!(
        previous
            .as_ref()
            .is_none_or(|session| session.status == SessionStatus::Stopped),
        "this environment is already running or was interrupted; see `parcela status`"
    );
    if let Some(expected) = predecessor {
        check_stopped(registry, workspace, expected)?;
    }
    let (log_path, log) = owner_log(&path)?;
    let mut command = crate::process::reexec()?;
    command
        .arg("--path")
        .arg(&workspace.source)
        .arg("--state-dir")
        .arg(registry.state_path())
        .args(["up", "--readiness-timeout", &timeout.to_string()]);
    if force_setup {
        command.arg("--setup");
    }
    if let Some(port) = port {
        command.args(["--backend-port", &port.to_string()]);
    }
    for name in crate::share::VARIABLES {
        command.env_remove(name);
    }
    // The snapshot contains checkout-specific tool variables. Keep it private and
    // remove it before releasing launch.lock, including on spawn or readiness failure.
    struct SnapshotFile(std::path::PathBuf);
    impl Drop for SnapshotFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let launch_file = path.join("launch.json");
    private::write_json(
        &launch_file,
        &LaunchSnapshot {
            source: workspace.source.clone(),
            manifest: manifest.clone(),
            predecessor: previous.clone(),
            expires_at_unix_ms,
            sharing: share.clone(),
            tools,
        },
    )?;
    let launch_file = SnapshotFile(launch_file);
    command.arg("--launch-file").arg(&launch_file.0);
    let signals = Signals::new()?;
    let mut owner = OwnedChild::spawn_logged(&mut command, log)?;
    let mut spinner = crate::paint::Spinner::new();
    let name = match workspace.role {
        crate::state::registry::Role::Primary => workspace.project_id.clone(),
        crate::state::registry::Role::Preview => {
            format!("{} ({})", workspace.label, workspace.project_id)
        }
    };
    let mut doing = String::new();
    let mut asked = std::time::Instant::now() - Duration::from_secs(1);
    // The owner enforces the readiness timeout itself, and does not count time spent in hooks.
    loop {
        ensure!(signals.received() == 0, "detached startup interrupted");
        ensure!(
            owner.poll()?.is_none(),
            "services stopped before they were ready; full log: {}",
            log_path.display()
        );
        let session = registry.session(&workspace.id)?.filter(|session| {
            previous
                .as_ref()
                .is_none_or(|old| old.token != session.token)
        });
        // Ask the owner what it is running at most twice a second, for the spinner only.
        if let Some(session) = &session
            && session.status != SessionStatus::Ready
            && asked.elapsed() >= Duration::from_millis(500)
        {
            asked = std::time::Instant::now();
            if let Ok(live) = control::request(&path, session, Action::Status) {
                doing = progress(&live);
            }
        }
        spinner.update(&format!("Starting {name}{doing}"));
        if let Some(session) = session
            && session.status == SessionStatus::Ready
            && let Ok(live) = control::request(&path, &session, Action::Status)
            && live["state"] == "ready"
            && live["owner_pid"].as_u64() == Some(u64::from(owner.id()))
        {
            drop(spinner);
            let mut resolved_workspace = workspace.clone();
            resolved_workspace.generation = session.generation;
            owner.detach();
            return Ok(
                json!({"workspace": resolved_workspace, "session": session, "detached": true, "live": live, "owner_log": log_path}),
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// What a starting owner is busy with, for the spinner: ` · running setup, web`.
fn progress(live: &Value) -> String {
    let running: Vec<&str> = live["services"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|service| service["status"] == "running" || service["status"] == "restarting")
        .filter_map(|service| service["name"].as_str())
        .collect();
    if running.is_empty() {
        String::new()
    } else {
        format!(" · {}", running.join(", "))
    }
}

pub fn current_session(registry: &Registry, expected: &Session) -> Result<Session> {
    let current = registry
        .session(&expected.environment_id)?
        .context("owner session missing")?;
    ensure!(
        current.token == expected.token && current.generation == expected.generation,
        "owner generation changed; refusing stale operation"
    );
    Ok(current)
}

fn active(registry: &Registry, workspace: &Workspace) -> Result<Option<Session>> {
    Ok(registry
        .session(&workspace.id)?
        .filter(|session| session.status != SessionStatus::Stopped))
}

/// A running environment's routed URL, else its reserved URL on the saved front door.
/// Neither proves that the service is reachable.
pub fn url(registry: &Registry, workspace: &Workspace) -> Result<String> {
    optional_url(registry, workspace)?.context("this environment has no HTTP services or URL")
}

pub fn optional_url(registry: &Registry, workspace: &Workspace) -> Result<Option<String>> {
    match active(registry, workspace)? {
        Some(session) => Ok(session.public_url),
        None if registry.hosts(&workspace.id)?.is_empty() => Ok(None),
        None => Ok(Some(
            FrontDoor::load(registry.state_path())?.url(&workspace.hostname),
        )),
    }
}

pub fn service_url(registry: &Registry, workspace: &Workspace, service: &str) -> Result<String> {
    crate::project::config::dns_label(service)?;
    let session = active(registry, workspace)?;
    if let Some(session) = &session
        && !session.endpoints.is_empty()
    {
        return session
            .endpoints
            .iter()
            .find(|endpoint| endpoint.service == service)
            .map(|endpoint| endpoint.public_url.clone())
            .with_context(|| {
                let names: Vec<&str> = session
                    .endpoints
                    .iter()
                    .map(|endpoint| endpoint.service.as_str())
                    .collect();
                format!(
                    "unknown service {service}; services with a URL: {}",
                    names.join(", ")
                )
            });
    }
    let hosts = registry.hosts(&workspace.id)?;
    let hostname = hosts.get(service).with_context(|| {
        let names: Vec<&str> = hosts.keys().map(String::as_str).collect();
        format!(
            "unknown service {service}; services with a URL: {}",
            names.join(", ")
        )
    })?;
    match session {
        Some(session) => Ok(session
            .public_url
            .context("this environment has no HTTP services or URL")?
            .replacen(&workspace.hostname, hostname, 1)),
        None => Ok(FrontDoor::load(registry.state_path())?.url(hostname)),
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchSnapshot {
    pub source: std::path::PathBuf,
    pub manifest: crate::project::config::Manifest,
    pub predecessor: Option<Session>,
    pub expires_at_unix_ms: Option<u64>,
    pub sharing: crate::share::Request,
    pub tools: std::collections::BTreeMap<String, String>,
}

/// A running `up` session whose owner died while recorded processes survive, by
/// birth identity. `up` takes it back through the recover path instead of starting a duplicate.
pub fn orphaned(registry: &Registry, workspace: &Workspace) -> Result<Option<Session>> {
    let Some(session) = registry.session(&workspace.id)? else {
        return Ok(None);
    };
    if !can_adopt(&session) {
        return Ok(None);
    }
    let Ok(record) =
        crate::environment::record::Record::read(&registry.runtime_path(workspace), &session)
    else {
        return Ok(None);
    };
    if record.owner.alive() || record.quiescent() {
        return Ok(None);
    }
    // Refuse before starting the proxy. The owner repeats this under lock.
    record.share.check_recovery()?;
    Ok(Some(session))
}

pub fn recover_detached(registry: &Registry, workspace: &Workspace) -> Result<Value> {
    let session = registry
        .session(&workspace.id)?
        .context("no session to recover")?;
    let path = registry.runtime_path(workspace);
    let evidence = crate::environment::record::Record::read(&path, &session)?;
    ensure!(
        !evidence.owner.alive(),
        "owner is still alive; use status/down"
    );
    let _launch = private::Lock::acquire(&path.join("launch.lock"))?;
    let (log_path, log) = owner_log(&path)?;
    let mut command = crate::process::reexec()?;
    command
        .arg("--state-dir")
        .arg(registry.state_path())
        .arg("--workspace")
        .arg(&workspace.id)
        .arg("recover");
    let mut owner = OwnedChild::spawn_logged(&mut command, log)?;
    // The recovery owner enforces the readiness timeout itself.
    loop {
        if let Some(exit) = owner.poll()? {
            let current = current_session(registry, &session)?;
            ensure!(
                exit.success() && current.status == SessionStatus::Stopped,
                "recovery owner exited; inspect {}",
                log_path.display()
            );
            let completed = crate::environment::record::Record::read(&path, &current)?;
            ensure!(
                completed.phase == crate::environment::record::Phase::Stopped
                    && completed.quiescent(),
                "recovery stopped receipt is incomplete; inspect {}",
                log_path.display()
            );
            return Ok(
                json!({"session":current,"environment_id":workspace.id,"generation":session.generation,"state":"stopped","recovered":true,"detached":true}),
            );
        }
        let current = current_session(registry, &session)?;
        if let Ok(live) = control::request(&path, &current, Action::Status)
            && live["state"] == "ready"
            && live["owner_pid"].as_u64() == Some(u64::from(owner.id()))
        {
            owner.detach();
            return Ok(json!({"session":current,"recovered":true,"detached":true,"live":live}));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The last `tail` lines of each process of the latest run, or of `service`, as (name, lines).
pub fn logs(
    registry: &Registry,
    workspace: &Workspace,
    service: Option<&str>,
    tail: usize,
) -> Result<Vec<(String, Vec<String>)>> {
    ensure!(
        (1..=10000).contains(&tail),
        "log tail must be between 1 and 10000"
    );
    let directory = crate::environment::logs::directory(&registry.runtime_path(workspace));
    let names = selected(&directory, service)?;
    names
        .into_iter()
        .map(|name| {
            let lines = crate::environment::logs::tail(&directory, &name, tail)?;
            Ok((name, lines))
        })
        .collect()
}

/// Every process with a log, or only `service`, which must be one of them.
fn selected(directory: &std::path::Path, service: Option<&str>) -> Result<Vec<String>> {
    let names = crate::environment::logs::names(directory)?;
    ensure!(!names.is_empty(), "no logs yet; run parcela up first");
    match service {
        Some(service) => {
            ensure!(
                names.iter().any(|name| name == service),
                "unknown service {service}; the latest run has {}",
                names.join(", ")
            );
            Ok(vec![service.to_owned()])
        }
        None => Ok(names),
    }
}

/// Prints the last `tail` lines, then new lines as they come, until the environment stops or a
/// signal arrives. Each line is prefixed with its process's name unless one is named.
pub fn follow_logs(
    registry: &Registry,
    workspace: &Workspace,
    service: Option<&str>,
    tail: u32,
) -> Result<()> {
    use std::io::Write;
    // Before the first line, so Ctrl-C always ends the loop below.
    let signals = Signals::new()?;
    let directory = crate::environment::logs::directory(&registry.runtime_path(workspace));
    let mut names = selected(&directory, service)?;
    let prefixed = service.is_none();
    let paint = crate::paint::Paint::stdout();
    let width = names.iter().map(String::len).max().unwrap_or(0);
    let print = |names: &[String], name: &str, line: &str| {
        let mut out = std::io::stdout().lock();
        let index = names.iter().position(|known| known == name).unwrap_or(0);
        let _ = if prefixed {
            writeln!(out, "{} {line}", paint.log_prefix(index, name, width))
        } else {
            writeln!(out, "{line}")
        };
    };
    // The tail and what follows come from the same reads, so no line falls between them.
    let mut follower =
        crate::environment::logs::Follower::new(&directory, Some(tail as usize), None);
    let mut running = true;
    while signals.received() == 0 {
        // One more read after the environment stops, for its last lines.
        let last = !running;
        follower.poll(|name, line| {
            if service.is_none_or(|service| service == name) {
                if !names.iter().any(|known| known == name) {
                    names.push(name.to_owned());
                }
                print(&names, name, line);
            }
        })?;
        let _ = std::io::stdout().flush();
        if last {
            break;
        }
        running = active(registry, workspace)?.is_some();
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}
