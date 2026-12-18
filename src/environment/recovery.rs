//! Taking over a run whose owner died, or marking it stopped once nothing of it is left.
use super::{
    echo::Echo,
    health::Health,
    launch::{SETUP_DONE, setup_pending},
    owner::Owner,
};
use crate::{
    environment::control::{self, Action},
    environment::lifecycle::current_session,
    environment::record::{Phase, Record},
    environment::supervisor::{self, Supervisor},
    process::{Identity, Signals},
    project::config::Manifest,
    proxy::router,
    state::private::{self, Lock},
    state::registry::{Registry, Session, SessionStatus, Workspace},
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    os::unix::fs::FileTypeExt,
    path::Path,
    thread,
    time::{Duration, Instant},
};

/// Advice for an unreachable run. Only a lifecycle command may take the owner lock, finish
/// outstanding stop commands, or release leases. It must verify the evidence again.
#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Advice {
    Exited,
    Adopt,
    FinishStop,
    #[serde(rename = "inspect")]
    ChangedLock,
    #[serde(rename = "inspect")]
    ReleaseStale,
    Inspect,
}

pub(super) fn can_adopt(session: &Session) -> bool {
    session.kind == "up"
        && matches!(
            session.status,
            SessionStatus::Starting | SessionStatus::Ready
        )
}

impl Advice {
    /// A missed reply from a live owner is unknown, not an interruption. Unlike a best-effort
    /// liveness probe, an identity read error cannot establish that a process exited.
    pub(super) fn interrupted(
        path: &Path,
        session: &Session,
        record: &Record,
    ) -> Result<Option<Self>> {
        if Identity::read(record.owner.pid)?.as_ref() == Some(&record.owner) {
            return Ok((session.status == SessionStatus::Interrupted).then_some(Self::Inspect));
        }
        Self::after_owner_exit(path, session, record).map(Some)
    }

    fn after_owner_exit(path: &Path, session: &Session, record: &Record) -> Result<Self> {
        private::existing_directory(path)?;
        let lock = path.join("owner.lock");
        let current = private::Identity::read(&lock)?;
        if !record.lock.same_inode(&current) {
            if releasable(path, session, record, &current).is_ok()
                && !current.locked(&lock)?
                && !operation_busy(path)?
            {
                return Ok(Self::ReleaseStale);
            }
            return Ok(Self::ChangedLock);
        }
        if !record.matches_lock(&current)? || current.locked(&lock)? {
            return Ok(Self::Inspect);
        }
        let socket = crate::state::sockets::environment(path)?.control;
        match std::fs::symlink_metadata(&socket) {
            Ok(meta) if meta.file_type().is_socket() && record.control.matches(&socket) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Ok(Self::Inspect),
        }
        if record.session.kind != session.kind
            || record
                .children
                .values()
                .any(|child| child.identity.is_none() && child.exit.is_none())
        {
            return Ok(Self::Inspect);
        }
        if session.status == SessionStatus::Interrupted
            || record.phase == Phase::Interrupted
            || record.diagnostic.is_some()
            || record.expired()
        {
            return Ok(Self::FinishStop);
        }
        // A lock on a renumbered device passed matches_lock only if every identity came
        // from an earlier boot. There is no need to probe the process tree again.
        if current == record.lock
            && let Some(advice) = Self::survivors(session, record)?
        {
            return Ok(advice);
        }
        Ok(if record.owes_stop_commands() {
            Self::FinishStop
        } else {
            Self::Exited
        })
    }

    fn survivors(session: &Session, record: &Record) -> Result<Option<Self>> {
        // Supervisor::adopt can only take over a recorded child. A surviving descendant
        // with no live parent in the graph still needs an explicit stop.
        for child in record.children.values() {
            let Some(identity) = &child.identity else {
                continue;
            };
            if Identity::read(identity.pid)?.as_ref() == Some(identity) {
                if child.exit.is_some()
                    || !can_adopt(session)
                    || !matches!(record.phase, Phase::Starting | Phase::Running)
                {
                    return Ok(Some(Self::FinishStop));
                }
                // Checking a saved Tailscale daemon invokes a binary. Inventory never does that.
                if record.share.tailscale.is_some() || record.share.check_recovery().is_err() {
                    return Ok(Some(Self::Inspect));
                }
                return Ok(Some(Self::Adopt));
            }
        }
        for identity in &record.processes {
            if Identity::read(identity.pid)?.as_ref() == Some(identity) {
                return Ok(Some(Self::FinishStop));
            }
        }
        Ok(None)
    }

    pub(super) fn diagnostic(self, record: &Record) -> String {
        match self {
            Self::Exited => "The owner and all recorded processes exited. Run `parcela up` to start again or `parcela down` to release the run.".into(),
            Self::Adopt => "The owner exited while services were running. Run `parcela up` to take back control or `parcela down` to stop them.".into(),
            Self::FinishStop => format!("{}. Run `parcela down` to finish stopping it.",
                record.diagnostic.as_deref().unwrap_or("The previous run needs cleanup")),
            Self::ReleaseStale => format!("The owner lock file changed since the previous boot. To release only this reservation, run `parcela -w {} down --release-stale {}`. No project commands will run.", record.session.environment_id, record.session.generation),
            Self::ChangedLock => "The owner lock file changed after launch. Parcela cannot verify ownership. Check for restored or moved state before attempting recovery.".into(),
            Self::Inspect => "Parcela could not verify that this run can be recovered safely. Check the owner log.".into(),
        }
    }
}

const OPERATIONS: [&str; 3] = ["restart.lock", "launch.lock", "task.lock"];

fn operation_busy(path: &Path) -> Result<bool> {
    for name in OPERATIONS {
        let lock = path.join(name);
        match std::fs::symlink_metadata(&lock) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        if private::Identity::read(&lock)?.locked(&lock)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// This check is shared by passive status and the locked, explicit release. No part
/// of normal shutdown or adoption can use it to bypass a replaced ownership lock.
fn releasable(
    path: &Path,
    session: &Session,
    record: &Record,
    lock: &private::Identity,
) -> Result<()> {
    ensure!(
        session.status == SessionStatus::Ready
            && record.phase == Phase::Running
            && session.kind == "up"
            && record.session.kind == session.kind
            && record.session.ports == session.ports
            && record.diagnostic.is_none(),
        "expected an uninterrupted, previously ready run with matching reservations"
    );
    ensure!(
        !record.lock.same_inode(lock),
        "owner lock is unchanged; use ordinary recovery"
    );
    ensure!(
        record.share == Default::default(),
        "shared runs require separate cleanup"
    );
    ensure!(
        !record.owes_stop_commands()
            && record
                .manifest
                .processes
                .keys()
                .all(|name| record.children.contains_key(name)),
        "incomplete service records or outstanding stop commands"
    );
    ensure!(
        record.previous_boot()?,
        "cannot verify every process belongs to the same earlier boot"
    );
    let socket = crate::state::sockets::environment(path)?.control;
    ensure!(
        matches!(std::fs::symlink_metadata(socket), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
        "cannot verify the control socket is absent"
    );
    Ok(())
}

/// Retire only the reviewed generation. Never contact the control socket, signal
/// a process, invoke project code, rewrite owner evidence or fall back to down.
pub fn release_stale(
    registry: &Registry,
    workspace: &Workspace,
    generation: i64,
) -> Result<serde_json::Value> {
    let session = registry
        .session(&workspace.id)?
        .context("no recorded run")?;
    ensure!(
        generation > 0 && session.generation == generation,
        "run changed; check parcela status"
    );
    let path = registry.runtime_path(workspace);
    private::existing_directory(&path)?;
    let [restart, launch, task] = OPERATIONS;
    let _restart = Lock::acquire(&path.join(restart))?;
    let _launch = Lock::acquire(&path.join(launch))?;
    let owner_path = path.join("owner.lock");
    let owner = Lock::acquire_existing(&owner_path)?;
    let _task = Lock::acquire(&path.join(task))?;
    let mut writer = Registry::open(registry.state_path(), true)?.context("registry missing")?;
    let current = current_session(&writer, &session)?;
    let record = Record::read(&path, &current)?;
    let lock = owner.identity()?;
    releasable(&path, &current, &record, &lock)?;
    ensure!(
        lock.matches(&owner_path),
        "ownership lock changed during recovery"
    );
    writer.session_status(&current, SessionStatus::Stopped)?;
    Ok(
        json!({"environment_id":workspace.id, "generation":generation, "state":"stopped", "released_stale":true}),
    )
}

/// The graph of a recorded run, for an owner that takes it over.
fn recorded_graph(
    registry: &Registry,
    record: &Record,
    workspace: &Workspace,
    path: &std::path::Path,
) -> Result<Vec<supervisor::Node>> {
    // Reuse the original tool paths and variables, even if the checkout or its version
    // manager has since changed. Never run stop commands with a different run's secrets.
    #[derive(serde::Deserialize)]
    struct Context {
        session: Session,
        environment: std::collections::BTreeMap<String, String>,
    }
    let env = match private::read_json::<Context>(&path.join("context.json")) {
        Ok(saved) => {
            ensure!(
                saved.session.environment_id == record.session.environment_id
                    && saved.session.generation == record.session.generation
                    && saved.session.token == record.session.token,
                "runtime context belongs to a different generation"
            );
            saved.environment
        }
        // Runs without a context file still have enough evidence to stop safely.
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            super::variables::for_session(
                &record.manifest,
                workspace,
                path,
                &record.session,
                &record.share,
                Default::default(),
            )?
        }
        Err(error) => return Err(error.context("read recorded tool environment")),
    };
    if record.session.kind == "run" {
        // Its one process always started, so its command is never needed again.
        return Ok(vec![supervisor::literal(
            record
                .manifest
                .default_service
                .as_deref()
                .context("run needs an HTTP service")?,
            &[],
            &env,
            &workspace.source,
        )]);
    }
    let endpoints = record
        .session
        .endpoints(record.manifest.default_service.as_deref());
    let https = if record.manifest.services.is_empty() {
        crate::proxy::frontdoor::DEFAULT_HTTPS_PORT
    } else {
        crate::proxy::frontdoor::FrontDoor::load(registry.state_path())?.https
    };
    supervisor::plan(
        &record.manifest,
        &endpoints,
        &env,
        &workspace.source,
        path,
        record.children.contains_key("setup") || setup_pending(&record.manifest, path),
        &record
            .share
            .processes(registry.state_path(), &record.manifest, &endpoints, https)?,
    )
}

pub fn recover(
    registry: &mut Registry,
    workspace: &Workspace,
    expected: &Session,
    stop: bool,
) -> Result<serde_json::Value> {
    ensure!(
        expected.environment_id == workspace.id,
        "recovery target changed"
    );
    let session = current_session(registry, expected)?;
    ensure!(
        stop || session.status != SessionStatus::Stopped,
        "session is already stopped; use an explicit up to start it"
    );
    let path = registry.runtime_path(workspace);
    private::existing_directory(&path)?;
    let sockets = crate::state::sockets::environment(&path)?;
    let budget = Record::read(&path, &session)?
        .manifest
        .shutdown_timeout_seconds;
    let deadline = Instant::now() + Duration::from_secs(budget + 10);
    let lock = loop {
        current_session(registry, expected)?;
        if let Some(lock) = Lock::try_acquire(&path.join("owner.lock"))? {
            break lock;
        }
        ensure!(
            stop,
            "recovery operation is already owned by another process"
        );
        ensure!(
            Instant::now() < deadline,
            "same-generation stop recovery did not complete; ownership retained, inspect owner logs"
        );
        let record = Record::read(&path, expected)?;
        if matches!(record.phase, Phase::Starting | Phase::Running)
            && record.owner.alive()
            && record.control.matches(&sockets.control)
            && record.lock.locked(&path.join("owner.lock"))?
        {
            let _ = control::request(&path, expected, Action::Stop);
        }
        thread::sleep(Duration::from_millis(50));
    };
    let session = current_session(registry, expected)?;
    if stop && session.status == SessionStatus::Stopped {
        return Ok(
            json!({"environment_id":workspace.id,"generation":session.generation,"state":"stopped","already_stopped":true}),
        );
    }
    let mut record = Record::read(&path, &session)?;
    ensure!(
        record.abandoned(&lock)?,
        "original owner or ownership lock is not safely recoverable"
    );
    if converge_crashed(registry, workspace, &session, &lock)? {
        return Ok(
            json!({"environment_id":workspace.id,"generation":session.generation,"state":"stopped","recovered":true}),
        );
    }
    // A changed account policy must never prevent shutdown.
    let stopping = stop
        || session.status == SessionStatus::Stopping
        || matches!(record.phase, Phase::Stopping | Phase::Interrupted);
    if !stopping {
        record.share.check_recovery()?;
    }
    let mut resolved = workspace.clone();
    resolved.generation = session.generation;
    let timeout = record.manifest.readiness_timeout_seconds;
    let nodes = recorded_graph(registry, &record, &resolved, &path)?;
    record.control.remove_socket(&sockets.control)?;
    let control = control::Server::bind(&path)?;
    record.owner = crate::process::Identity::read(std::process::id())?
        .context("recovery owner birth unavailable")?;
    record.control = private::Identity::read(&sockets.control)?;
    // Exits recorded after the first ready are not startup failures for the new owner either.
    let was_ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
        record.phase == Phase::Running,
    ));
    record.phase = if stopping {
        Phase::Stopping
    } else {
        Phase::Starting
    };
    let supervisor = Supervisor::adopt(nodes, &path, &record.children);
    // Adoption can already have learned a hook's exit from its receipt.
    record.children = supervisor.children();
    record.refresh(&path)?;
    record.save(&path)?;
    registry.session_status(&session, record.phase.status())?;
    let setup = record.session.kind == "up" && setup_pending(&record.manifest, &path);
    // A stop prints nothing, so `down` stays one JSON document.
    let echo = (!stop).then(|| {
        Echo::start(
            &path,
            supervisor.names(),
            record.session.kind == "up",
            true,
            was_ready.clone(),
        )
    });
    let health = Health::start(&record);
    let result = Owner {
        // Adoption must not reset the displayed uptime of an existing run.
        started_at_unix_ms: None,
        replacement: None,
        registry,
        health,
        workspace: &resolved,
        path: &path,
        record,
        supervisor,
        control,
        signals: Signals::new()?,
        setup,
        ready: was_ready,
    }
    .monitor(timeout);
    if let Some(echo) = echo {
        echo.finish();
    }
    result?;
    Ok(
        json!({"environment_id":workspace.id,"generation":session.generation,"state":"stopped","recovered":true}),
    )
}

/// Marks a run stopped once its owner and every recorded process are gone by birth identity.
/// It signals nothing; any surviving or unprovable identity leaves the session untouched.
fn converge_crashed(
    registry: &mut Registry,
    workspace: &Workspace,
    session: &Session,
    lock: &Lock,
) -> Result<bool> {
    let path = &registry.runtime_path(workspace);
    let Ok(mut record) = Record::read(path, session) else {
        // The owner died after leasing ports and before saving its record, which it does before
        // starting any process. The caller holds owner.lock, so that owner is gone.
        if session.status != SessionStatus::Starting {
            return Ok(false);
        }
        control::remove_dead(path)?;
        registry.session_status(session, SessionStatus::Stopped)?;
        return Ok(true);
    };
    if !record.abandoned(lock)? || !record.quiescent() {
        return Ok(false);
    }
    // A quiescent graph skips adoption. Keep a successful setup before a
    // fresh generation clears the hook receipts. A recorded exit wins.
    if record.session.kind == "up"
        && setup_pending(&record.manifest, path)
        && let Some(setup) = record.children.get_mut("setup")
    {
        setup.exit = setup
            .exit
            .or_else(|| supervisor::read_hook_exit(path, "setup"));
        if setup.exit == Some(0) {
            private::write_bytes(&path.join(SETUP_DONE), b"")?;
        }
    }
    finish_stop_commands(registry, workspace, &mut record, path)?;
    record.phase = Phase::Stopped;
    record.save(path)?;
    record
        .control
        .remove_socket(&crate::state::sockets::environment(path)?.control)?;
    registry.session_status(session, SessionStatus::Stopped)?;
    if record.manifest.default_service.is_some() {
        router::resync(registry);
    }
    Ok(true)
}

/// Runs the `stop` commands a crashed run still owes, for services whose processes are gone but
/// whose containers or other outside resources may still run. The caller holds owner.lock.
fn finish_stop_commands(
    registry: &mut Registry,
    workspace: &Workspace,
    record: &mut Record,
    path: &std::path::Path,
) -> Result<()> {
    if !record.owes_stop_commands() {
        return Ok(());
    }
    // A retry runs each command as parcela.yaml has it now, so fixing a failing one is enough.
    if let Ok(mut current) = Manifest::load(&workspace.source.join("parcela.yaml"))
        && crate::project::compose::resolve(&mut current, &workspace.source).is_ok()
    {
        for (name, process) in &mut record.manifest.processes {
            if let Some(now) = current.processes.get(name) {
                process.stop.clone_from(&now.stop);
            }
        }
    }
    let mut resolved = workspace.clone();
    resolved.generation = record.session.generation;
    let nodes = recorded_graph(registry, record, &resolved, path)?;
    let mut supervisor = Supervisor::adopt(nodes, path, &record.children);
    supervisor.stop();
    let deadline = Instant::now() + Duration::from_secs(record.manifest.shutdown_timeout_seconds);
    while supervisor.finished().is_none() && Instant::now() < deadline {
        if supervisor.tick(|_| Ok(()))? {
            record.children = supervisor.children();
            record.save(path)?;
        }
        thread::sleep(Duration::from_millis(50));
    }
    record.children = supervisor.children();
    let failure = supervisor.stop_failure().or_else(|| {
        supervisor
            .finished()
            .is_none()
            .then(|| "a stop command did not finish".to_owned())
    });
    if let Some(failure) = failure {
        record.diagnostic = Some(failure.clone());
        record.phase = Phase::Interrupted;
        record.save(path)?;
        registry.session_status(&record.session, SessionStatus::Interrupted)?;
        anyhow::bail!(
            "shutdown incomplete: {failure}; fix it if needed, then run parcela down again"
        );
    }
    record.save(path)
}

/// Lets a new run replace a predecessor that crashed together with its whole recorded tree.
pub fn converge_crashed_session(
    registry: &mut Registry,
    workspace: &Workspace,
    lock: &Lock,
) -> Result<bool> {
    if let Some(session) = registry.session(&workspace.id)?
        && session.status != SessionStatus::Stopped
    {
        return converge_crashed(registry, workspace, &session, lock);
    }
    Ok(false)
}
