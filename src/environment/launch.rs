//! `parcela up` and `parcela run`: check a request, lease its ports and start an owner.
use super::{
    echo::Echo,
    health::Health,
    owner::Owner,
    recovery::converge_crashed_session,
    variables::{build, for_session, prepare_directory},
};
use crate::{
    environment::control,
    environment::record::{Phase, Record},
    environment::supervisor::{self, Supervisor},
    process::Signals,
    project::config::Manifest,
    proxy::router::{self, Router},
    share::{self, Share},
    state::private::{self, Lock},
    state::registry::{Registry, SessionStatus, Workspace},
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub enum Launch<'a> {
    /// `parcela run -- argv`: one process as the web service.
    Command(&'a [String]),
    /// `parcela up`: the graph from `parcela.yaml`.
    Up,
}

/// Inputs pinned by the CLI before replacing a generation or handing off to a detached owner.
/// Port selection and listener ownership are checked again when the owner starts.
pub struct Plan<'a> {
    /// A reviewed stop must still be the latest run when we own the launch locks.
    pub predecessor: Option<&'a crate::state::registry::Session>,
    pub launch: Launch<'a>,
    pub expires_at_unix_ms: Option<u64>,
    /// Held by the foreground launcher through registration, or by the
    /// detached launcher until the child confirms the new generation.
    pub restart_slot: Option<Lock>,
    pub force_setup: bool,
    pub backend_port: Option<u16>,
    pub timeout: u64,
    pub share: &'a share::Request,
    pub tools: BTreeMap<String, String>,
}

pub fn run(
    registry: &mut Registry,
    manifest: &Manifest,
    workspace: &Workspace,
    plan: Plan<'_>,
) -> Result<i32> {
    preflight(registry, manifest, workspace, &plan, false)?;
    let Plan {
        predecessor,
        launch,
        expires_at_unix_ms,
        restart_slot,
        force_setup,
        backend_port,
        timeout,
        share: request,
        tools,
    } = plan;
    let router = if manifest.services.is_empty() {
        None
    } else {
        let router = crate::proxy::ensure_running(registry.state_path(), &workspace.hostname)?;
        ensure!(
            !request.tailscale || router.protocol == router::PROTOCOL,
            "Tailscale sharing requires the current proxy. Run `parcela server restart`"
        );
        crate::proxy::offer_trust(registry.state_path());
        Some(router)
    };
    let path = prepare_directory(registry, workspace)?;
    let owner_lock = Lock::acquire(&path.join("owner.lock"))?;
    if let Some(expected) = predecessor {
        super::lifecycle::check_stopped(registry, workspace, expected)?;
    } else {
        converge_crashed_session(registry, workspace, &owner_lock)?;
    }
    let (endpoints, ports, probes) = crate::state::ports::allocate(
        registry,
        manifest,
        workspace,
        router.as_ref(),
        backend_port,
        Default::default(),
    )?;
    let default = endpoints
        .iter()
        .find(|endpoint| Some(endpoint.service.as_str()) == manifest.default_service.as_deref());
    let share = Share::plan(
        registry.state_path(),
        request,
        &endpoints,
        https_port(router.as_ref()),
    )?;
    let kind = match launch {
        Launch::Command(_) => "run",
        Launch::Up => "up",
    };
    // Registered before the session exists: an interrupt during startup reaches the owner loop
    // instead of killing Parcela with leased ports and no owner record.
    let signals = Signals::new()?;
    let session = match (router.as_ref(), default) {
        (Some(router), Some(default)) => registry.begin_endpoints(
            workspace,
            &router.token,
            default.backend_port,
            kind,
            &default.public_url,
            &endpoints,
            &ports,
        )?,
        (None, None) => registry.begin_processes(workspace, &ports)?,
        _ => anyhow::bail!("HTTP routing configuration is incomplete"),
    };
    let started_at_unix_ms = crate::proxy::opens::now_unix_ms().try_into().ok();
    drop(restart_slot);
    // owner.json is saved before any process starts, so recovery always knows what ran.
    let launched = (|| -> Result<_> {
        let mut workspace = registry.current(&workspace.source, manifest)?;
        workspace.generation = session.generation;
        let env = for_session(manifest, &workspace, &path, &session, &share, tools)?;
        let sockets = crate::state::sockets::environment(&path)?;
        private::write_json(
            &path.join("context.json"),
            &json!({"session":session,"environment":env,"source":workspace.source,"sockets":{"control":sockets.control},"isolation":"routing-only; project must consume declared private paths"}),
        )?;
        let nodes = match launch {
            Launch::Command(argv) => {
                ensure!(!argv.is_empty(), "literal command argv required after --");
                vec![supervisor::literal(
                    manifest
                        .default_service
                        .as_deref()
                        .context("run needs an HTTP service")?,
                    argv,
                    &env,
                    &workspace.source,
                )]
            }
            Launch::Up => {
                // Recovery can restore a lost marker. Only the owner of the new
                // generation can clear it for an explicit --setup.
                if force_setup {
                    match std::fs::remove_file(path.join(SETUP_DONE)) {
                        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                            return Err(error).context("forget the finished setup");
                        }
                        _ => {}
                    }
                }
                let hooks = path.join(HOOKS_DIR);
                if hooks.exists() {
                    std::fs::remove_dir_all(&hooks)?;
                }
                private::directory(&hooks)?;
                if let Some(compose) = manifest.compose() {
                    crate::project::compose::write_override(&path, compose, &session.ports)?;
                }
                let endpoints = session.endpoints(manifest.default_service.as_deref());
                supervisor::plan(
                    manifest,
                    &endpoints,
                    &env,
                    &workspace.source,
                    &path,
                    setup_pending(manifest, &path),
                    &share.processes(
                        registry.state_path(),
                        manifest,
                        &endpoints,
                        https_port(router.as_ref()),
                    )?,
                )?
            }
        };
        let control = control::Server::bind(&path)?;
        let record = Record {
            session: session.clone(),
            phase: Phase::Starting,
            expires_at_unix_ms,
            owner: crate::process::Identity::read(std::process::id())?
                .context("owner birth unavailable")?,
            lock: owner_lock.identity()?,
            control: private::Identity::read(&sockets.control)?,
            children: BTreeMap::new(),
            processes: Vec::new(),
            manifest: manifest.clone(),
            diagnostic: None,
            share,
        };
        record.save(&path)?;
        let supervisor = Supervisor::new(nodes, &path)?;
        // This is not an atomic socket handoff. Durable lease and listener ownership checks
        // prevent publishing a foreign listener.
        drop(probes);
        Ok((workspace, control, supervisor, record))
    })();
    let (workspace, control, supervisor, record) = match launched {
        Ok(launched) => launched,
        Err(error) => {
            registry.session_status(&session, SessionStatus::Stopped)?;
            return Err(error);
        }
    };
    let setup = matches!(launch, Launch::Up) && setup_pending(manifest, &path);
    let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let echo = Echo::start(
        &path,
        supervisor.names(),
        matches!(launch, Launch::Up),
        false,
        ready.clone(),
    );
    let health = Health::start(&record);
    let result = Owner {
        started_at_unix_ms,
        replacement: None,
        registry,
        health,
        workspace: &workspace,
        path: &path,
        record,
        supervisor,
        control,
        signals,
        setup,
        ready,
    }
    .monitor(timeout);
    echo.finish();
    result
}

/// Whether this run still owes the environment its one-time `hooks.setup`.
pub(super) fn setup_pending(manifest: &Manifest, runtime: &std::path::Path) -> bool {
    manifest.hooks.setup.is_some() && !runtime.join(SETUP_DONE).exists()
}

/// Written once `hooks.setup` has succeeded. `up --setup` removes it.
pub(super) const SETUP_DONE: &str = "setup-complete";
/// Each hook writes `<name>.exit` here when it finishes.
const HOOKS_DIR: &str = "hooks";

pub fn validate_request(
    manifest: &Manifest,
    launch: Launch<'_>,
    port: Option<u16>,
    timeout: u64,
    request: &share::Request,
) -> Result<()> {
    ensure!(
        request.service.is_none() || !manifest.services.values().any(|s| s.wildcard),
        "nested tenant names require an external domain bridge"
    );
    ensure!(
        matches!(launch, Launch::Up) || manifest.services.len() == 1,
        "literal run supports one HTTP service; use up for a service set"
    );
    ensure!(
        (1..=86400).contains(&timeout),
        "readiness timeout must be between 1 and 86400"
    );
    ensure!(
        !manifest.services.is_empty() || (port.is_none() && !request.any()),
        "--backend-port, --lan, --lan-ip, --tailscale and --domain need an HTTP service"
    );
    Ok(())
}

pub fn preflight(
    registry: &Registry,
    manifest: &Manifest,
    workspace: &Workspace,
    plan: &Plan<'_>,
    replacing: bool,
) -> Result<()> {
    let Plan {
        launch,
        force_setup,
        backend_port: port,
        timeout,
        share: request,
        ref tools,
        ..
    } = *plan;
    validate_request(manifest, launch, port, timeout, request)?;
    if let Some(deadline) = plan.expires_at_unix_ms {
        ensure!(
            workspace.role == crate::state::registry::Role::Preview,
            "--ttl only applies to preview environments"
        );
        ensure!(
            u128::from(deadline) > crate::proxy::opens::now_unix_ms(),
            "preview lifetime expired before startup"
        );
    }
    let path = registry.runtime_path(workspace);
    let mut resolved = workspace.clone();
    resolved.generation += 1;
    // Checked against the saved front door, so a failing launch never starts the proxy.
    if manifest.services.is_empty() {
        crate::proxy::check_watcher_compatibility(registry.state_path())?;
    } else if request.tailscale {
        // Reject an incompatible running proxy before a restart stops the app.
        crate::proxy::check_session_compatibility(registry.state_path(), "Tailscale leases")?;
    }
    let active_router = if manifest.services.is_empty() {
        None
    } else {
        Some(Router {
            token: String::new(),
            front_door: crate::proxy::frontdoor::FrontDoor::load(registry.state_path())?,
            version: router::VERSION.into(),
            protocol: router::PROTOCOL,
        })
    };
    registry.check_capacity(workspace)?;
    registry.check_hosts(manifest, workspace)?;
    let reusable = preflight_ports(registry, workspace, replacing)?;
    let (endpoints, ports, _probes) = crate::state::ports::allocate(
        registry,
        manifest,
        workspace,
        active_router.as_ref(),
        port,
        reusable,
    )?;
    let default = endpoints
        .iter()
        .find(|endpoint| Some(endpoint.service.as_str()) == manifest.default_service.as_deref());
    ensure!(
        request.service.is_none() || !manifest.services.values().any(|s| s.wildcard),
        "nested tenant names require an external domain bridge"
    );
    ensure!(
        matches!(launch, Launch::Up) || !request.any(),
        "sharing needs up; run starts no publishers"
    );
    let share = Share::plan(
        registry.state_path(),
        request,
        &endpoints,
        https_port(active_router.as_ref()),
    )?;
    let mut env = tools.clone();
    env.extend(build(
        manifest,
        &resolved,
        &path,
        default.map_or("", |endpoint| endpoint.public_url.as_str()),
        default.map(|endpoint| endpoint.backend_port),
        &endpoints,
        &ports,
        &share,
    )?);
    if matches!(launch, Launch::Up) {
        // Builds the graph only to check it, such as each service's `env`.
        supervisor::plan(
            manifest,
            &endpoints,
            &env,
            &workspace.source,
            &path,
            force_setup || setup_pending(manifest, &path),
            &share.processes(
                registry.state_path(),
                manifest,
                &endpoints,
                https_port(active_router.as_ref()),
            )?,
        )?;
    }
    Ok(())
}

/// A crashed owner leaves leases behind until the next owner takes the lock and
/// finishes shutdown. Preflight can count its unbound ports. Only a restart can
/// also count a bound port, after verifying who holds the listener.
fn preflight_ports(
    registry: &Registry,
    workspace: &Workspace,
    replacing: bool,
) -> Result<BTreeSet<u16>> {
    let Some(session) = registry
        .session(&workspace.id)?
        .filter(|s| s.status != SessionStatus::Stopped)
    else {
        return Ok(BTreeSet::new());
    };
    let path = registry.runtime_path(workspace);
    let owner_lock = path.join("owner.lock");
    if !replacing && owner_lock.exists() {
        ensure!(
            Lock::try_acquire(&owner_lock)?.is_some(),
            "this environment is already running or was interrupted; see `parcela status`"
        );
    }
    let mut reusable = BTreeSet::new();
    if replacing && session.status == SessionStatus::Ready {
        let record = Record::read(&path, &session)?;
        if record.owner_holds(&path) {
            let roots = record.roots();
            let busy: Vec<_> = session
                .leased_ports()
                .into_iter()
                .filter(|port| crate::state::ports::claim(*port).is_none())
                .collect();
            let listeners = crate::process::Listeners::inspect(busy.iter().copied())?;
            for port in busy {
                if listeners
                    .owned(port, &roots)
                    .is_ok_and(|pids| !pids.is_empty())
                {
                    reusable.insert(port);
                }
            }
        }
    }
    Ok(reusable)
}

/// The front door's HTTPS port, or the default one for a run that needs no proxy.
fn https_port(router: Option<&Router>) -> u16 {
    router.map_or(crate::proxy::frontdoor::DEFAULT_HTTPS_PORT, |router| {
        router.front_door.https
    })
}
