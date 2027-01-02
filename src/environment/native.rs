//! Account-side graph construction and listener checks. The machine supplies
//! leased ports and exact origins. A project never chooses a route or grant.

mod command;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use command::run as run_command;
pub use command::{Activity, rescue};
pub(super) use command::{Gate, Guard, Task};
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

use super::{
    supervisor::{self, Child, Node, Probe},
    variables,
};
use crate::{
    machine::checkout::Workspace,
    process::{Identity, VerifiedListener},
    project::config::{self, Manifest},
    state::{private, workspace::Endpoint},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::TcpStream,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

#[derive(Debug)]
pub(super) struct Launch {
    workspace: Workspace,
    runtime: PathBuf,
    pub ports: BTreeMap<String, u16>,
}

impl Launch {
    /// Refuse a mixture of launch contexts, including a plan constructed for
    /// a different resource root. Check on adoption as well as fresh start.
    pub(super) fn scope<'a>(nodes: &'a [Node], runtime: &Path) -> Result<Option<&'a Self>> {
        let Some(first) = nodes.first() else {
            return Ok(None);
        };
        let launch = &first.launch;
        ensure!(
            launch.runtime == runtime && nodes.iter().all(|node| Arc::ptr_eq(&node.launch, launch)),
            "process graph contains a different launch context"
        );
        Ok(Some(launch))
    }

    /// Applied to hooks, services, execution probes and stop commands alike.
    fn configure(&self, command: &mut Command, path: &Path) -> Result<PathBuf> {
        let checkout = &self.workspace.verified()?.source;
        let path = path
            .canonicalize()
            .context("resolve service working directory")?;
        ensure!(
            path.starts_with(checkout) && path.is_dir(),
            "service working directory must stay inside the approved checkout"
        );
        command.current_dir(&path);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: no pointer arguments or failure cases.
            ensure!(
                unsafe {
                    libc::getuid() != 0
                        && libc::getuid() == libc::geteuid()
                        && libc::getgid() == libc::getegid()
                },
                "native commands require an unprivileged account"
            );
            #[cfg(target_os = "macos")]
            let descriptors = crate::process::launch_fds()?;
            // SAFETY: in the forked child only async-signal-safe calls are
            // made. Mark, rather than close, the runtime's exec error pipe.
            unsafe {
                command.pre_exec(move || {
                    if libc::setsid() < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    #[cfg(target_os = "macos")]
                    for &fd in &descriptors {
                        if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                            let error = std::io::Error::last_os_error();
                            if error.raw_os_error() != Some(libc::EBADF) {
                                return Err(error);
                            }
                        }
                    }
                    #[cfg(target_os = "linux")]
                    if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0
                        || libc::syscall(
                            libc::SYS_close_range,
                            3_u32,
                            u32::MAX,
                            libc::CLOSE_RANGE_CLOEXEC,
                        ) < 0
                    {
                        return Err(std::io::Error::last_os_error());
                    }
                    libc::umask(0o077);
                    Ok(())
                });
            }
            Ok(path)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        bail!("native process launch is unavailable on this platform")
    }
}

/// Prepare only the current workspace's owner-private runtime.
pub(super) fn prepare(nodes: &[Node], runtime: &Path) -> Result<()> {
    private::directory(runtime)?;
    for path in ["home", "tmp", "cache", "hooks", "log"] {
        private::directory(&runtime.join(path))?;
    }
    if nodes
        .first()
        .map(|node| &node.launch)
        .is_some_and(|launch| launch.workspace.checkout.data_home.is_none())
    {
        private::directory(&runtime.join("data"))?;
    }
    // Only the markers of hooks actually scheduled for a fresh generation.
    // Adoption still needs the previous generation's completion evidence.
    for node in nodes
        .iter()
        .filter(|node| node.kind == supervisor::Kind::Hook)
    {
        let exit = supervisor::hook_exit(runtime, &node.name);
        match std::fs::symlink_metadata(&exit) {
            Ok(_) => {
                private::credential(&exit).context("unsafe hook exit marker")?;
                std::fs::remove_file(&exit)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Per-launch input only. Do not derive Debug or Serialize on credentials.
#[derive(Default)]
pub(crate) struct Inputs {
    /// A checkout-local default. The manifest may extend it and a private PATH wins.
    pub tool_path: Option<String>,
    pub candidates: BTreeMap<String, Vec<String>>,
    pub environment: BTreeMap<String, Option<String>>,
}

fn workspace_environment(
    approved: &Workspace,
    runtime: &Path,
    inputs: &Inputs,
) -> Result<BTreeMap<String, String>> {
    let workspace = approved.verified()?;
    ensure!(
        workspace.source.is_absolute() && runtime.is_absolute(),
        "absolute checkout and runtime paths required"
    );
    let id = workspace.id.to_string();
    ensure!(
        runtime.file_name().and_then(|name| name.to_str()) == Some(&id),
        "runtime path must be keyed by the workspace UUID"
    );
    let mut base = variables::WorkspaceContext {
        id: &id,
        project_id: &workspace.project_id,
        role: workspace.role,
        label: &workspace.label,
        source: &workspace.source,
        generation: approved.generation,
    }
    .variables(runtime)?;
    if let Some(home) = &workspace.data_home {
        let data = crate::machine::data::home_workspace(home, workspace.id).join("data");
        base.insert(
            "PARCELA_DATA_DIR".into(),
            data.to_str().context("non-UTF-8 data path")?.into(),
        );
    }
    // A cleared environment otherwise leaves programs reading project
    // files as ASCII. Keep the default independent of the caller's locale.
    base.insert("LANG".into(), "C.UTF-8".into());
    base.insert(
        "PATH".into(),
        inputs
            .tool_path
            .clone()
            .unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into()),
    );
    for (key, directory) in [
        ("HOME", "home"),
        ("TMPDIR", "tmp"),
        ("XDG_CACHE_HOME", "cache"),
    ] {
        base.insert(
            key.into(),
            runtime
                .join(directory)
                .to_str()
                .context("non-UTF-8 runtime path")?
                .into(),
        );
    }
    // Even a project-defined docker compose command must not derive this
    // resource name from the branch, checkout path or mutable display name.
    base.insert(
        "COMPOSE_PROJECT_NAME".into(),
        format!("parcela-{}", workspace.id.simple()),
    );
    for (key, value) in &inputs.environment {
        if let Some(value) = value {
            base.insert(key.clone(), value.clone());
        } else {
            base.remove(key);
        }
    }
    Ok(base)
}

fn project_environment<'a>(
    env: &mut BTreeMap<String, String>,
    variables: impl Iterator<Item = (&'a String, &'a String)>,
    inputs: &Inputs,
) -> Result<()> {
    for (key, value) in variables {
        ensure!(
            key != "COMPOSE_PROJECT_NAME",
            "COMPOSE_PROJECT_NAME is bound to the workspace UUID"
        );
        // An explicit account value (including an unset) applies
        // to every command, even over a service-specific default.
        if !inputs.environment.contains_key(key) {
            env.insert(key.clone(), variables::resolve(key, value, env)?);
        }
    }
    Ok(())
}

/// A final hook has its own quota-counted lease, never a port, service or
/// private address from a previous run. No setup or service can be scheduled.
pub(crate) fn teardown(
    manifest: &Manifest,
    approved: &Workspace,
    runtime: &Path,
    inputs: &Inputs,
) -> Result<Vec<Node>> {
    manifest.validate()?;
    ensure!(
        manifest.compose().is_none() && inputs.candidates.is_empty(),
        "teardown requires a local project without Compose"
    );
    let hook = manifest
        .hooks
        .teardown
        .as_ref()
        .context("no teardown hook")?;
    let mut env = workspace_environment(approved, runtime, inputs)?;
    project_environment(&mut env, manifest.environment.iter(), inputs)?;
    Ok(vec![Node {
        launch: Arc::new(Launch {
            workspace: approved.clone(),
            runtime: runtime.to_owned(),
            ports: BTreeMap::new(),
        }),
        name: "teardown".into(),
        kind: supervisor::Kind::Hook,
        command: hook.command.clone(),
        working_dir: approved.checkout.source.clone(),
        env,
        depends_on: Vec::new(),
        probe: None,
        max_restarts: 0,
        stop: None,
    }])
}

/// Plan a trusted local run without running any project code. `runtime` is
/// the private directory for the immutable workspace ID, never its label.
pub(crate) fn plan(
    manifest: &Manifest,
    approved: &Workspace,
    runtime: &Path,
    endpoints: &[Endpoint],
    ports: &BTreeMap<String, u16>,
    inputs: &Inputs,
    setup: bool,
) -> Result<Vec<Node>> {
    ensure!(
        cfg!(any(target_os = "linux", target_os = "macos")),
        "native process launch is unavailable on this platform"
    );
    manifest.validate()?;
    ensure!(
        manifest.compose().is_none(),
        "native Compose support requires verified engine and published-port ownership"
    );
    manifest.check_commands()?;
    let mut base = workspace_environment(approved, runtime, inputs)?;
    let workspace = &approved.checkout;
    let candidates = &inputs.candidates;
    validate_bindings(endpoints, ports)?;
    ensure!(
        manifest.services.len() == endpoints.len()
            && endpoints
                .iter()
                .all(|e| manifest.services.contains_key(&e.service)
                    && manifest.processes.contains_key(&e.service)),
        "HTTP reservations do not match the project"
    );
    ensure!(
        manifest.ports.len() == ports.len()
            && manifest.ports.iter().all(|name| ports.contains_key(name)),
        "named port reservations do not match the project"
    );
    ensure!(
        candidates
            .keys()
            .all(|name| manifest.services.contains_key(name)),
        "candidate origins require an HTTP service"
    );

    let launch = Arc::new(Launch {
        workspace: approved.clone(),
        runtime: runtime.to_owned(),
        ports: ports.clone(),
    });
    let mut default = None;
    for endpoint in endpoints {
        if manifest.default_service.as_deref() == Some(endpoint.service.as_str()) {
            default = Some(endpoint);
        }
        let prefix = format!(
            "PARCELA_SERVICE_{}",
            endpoint.service.to_ascii_uppercase().replace('-', "_")
        );
        base.insert(format!("{prefix}_URL"), endpoint.public_url.clone());
        base.insert(format!("{prefix}_HOSTNAME"), endpoint.hostname.clone());
        base.insert(format!("{prefix}_PORT"), endpoint.backend_port.to_string());
    }
    for (name, port) in ports {
        base.insert(config::port_variable(name), port.to_string());
    }
    let mut seen_origins = BTreeSet::new();
    for origin in candidates.values().flatten() {
        candidate_host(origin)?;
        ensure!(seen_origins.insert(origin), "duplicate candidate origin");
    }
    let mut nodes = supervisor::graph(
        &launch,
        manifest,
        endpoints,
        &workspace.source,
        runtime,
        setup,
        |name, public| {
            let mut env = base.clone();
            if let Some(endpoint) = public.or(default) {
                env.insert("PARCELA_URL".into(), endpoint.public_url.clone());
                env.insert("PARCELA_HOSTNAME".into(), endpoint.hostname.clone());
            }
            let origins = candidates.get(name).map(Vec::as_slice).unwrap_or_default();
            let hosts = origins
                .iter()
                .map(|origin| candidate_host(origin))
                .collect::<Result<Vec<_>>>()?;
            env.insert("PARCELA_CANDIDATE_ORIGINS".into(), origins.join(","));
            env.insert("PARCELA_CANDIDATE_HOSTS".into(), hosts.join(","));
            if let Some(endpoint) = public {
                let hosts: Vec<_> = std::iter::once(endpoint.hostname.as_str())
                    .chain(hosts)
                    .collect();
                let hosts = hosts.join(",");
                // Development servers refuse hosts they don't know. Tools with
                // a variable for it need no code. A project can replace these.
                for tool in ALLOWED_HOSTS {
                    env.insert((*tool).into(), hosts.clone());
                }
                env.insert("PARCELA_HOSTS".into(), hosts);
                env.insert("PORT".into(), endpoint.backend_port.to_string());
            }
            let local = manifest
                .processes
                .get(name)
                .into_iter()
                .flat_map(|p| &p.env);
            project_environment(&mut env, manifest.environment.iter().chain(local), inputs)?;
            Ok(env)
        },
    )?;
    for node in &mut nodes {
        if let Some(Probe::Http { host, .. }) = &mut node.probe {
            *host = node.env["PARCELA_URL"]
                .trim_start_matches("https://")
                .to_owned();
        }
    }
    Ok(nodes)
}

/// Names documented by Rails and Vite. Everything else can read `PARCELA_HOSTS`.
const ALLOWED_HOSTS: &[&str] = &[
    "RAILS_DEVELOPMENT_HOSTS",
    "__VITE_ADDITIONAL_SERVER_ALLOWED_HOSTS",
];

fn candidate_host(origin: &str) -> Result<&str> {
    let authority = origin
        .strip_prefix("https://")
        .context("candidate origin must be HTTPS")?;
    let host = match authority.split_once(':') {
        Some((host, port)) => {
            ensure!(
                !port.starts_with('0')
                    && port.bytes().all(|b| b.is_ascii_digit())
                    && port.parse::<u16>().is_ok_and(|p| p > 0 && p != 443),
                "invalid or redundant candidate port"
            );
            host
        }
        None => authority,
    };
    ensure!(
        host.len() <= 253
            && host.contains('.')
            && !host.ends_with(".localhost")
            && host.parse::<std::net::IpAddr>().is_err()
            && host
                .split('.')
                .all(|label| config::dns_label(label).is_ok()),
        "expected an exact external DNS origin without a path or credentials"
    );
    Ok(host)
}

fn validate_bindings(endpoints: &[Endpoint], ports: &BTreeMap<String, u16>) -> Result<()> {
    let mut assigned = BTreeSet::new();
    let mut services = BTreeSet::new();
    let mut hosts = BTreeSet::new();
    let mut ingress = None;
    for endpoint in endpoints {
        endpoint.validate()?;
        let authority = endpoint.public_url.trim_start_matches("https://");
        let port = authority
            .split_once(':')
            .map_or(Ok(443), |(_, port)| port.parse::<u16>())?;
        ensure!(
            ingress
                .replace(port)
                .is_none_or(|existing| existing == port),
            "service origins require a single local listener"
        );
        ensure!(
            services.insert(&endpoint.service)
                && hosts.insert(&endpoint.hostname)
                && assigned.insert(endpoint.backend_port),
            "duplicate HTTP reservation"
        );
    }
    for (name, port) in ports {
        config::port_name(name)?;
        ensure!(
            *port >= 1024 && assigned.insert(*port),
            "invalid or duplicate named port {name}"
        );
    }
    ensure!(
        ingress.is_none_or(|port| !assigned.contains(&port)),
        "backend lease overlaps local ingress"
    );
    Ok(())
}

/// Reconstruct HTTP proofs for the account agent from the owner's durable
/// child records. A matching PID and port cannot replace a successful probe.
/// Bindings and named ports belong to the run. After validating them, omit
/// unavailable listeners individually. A process can exit or rebind between
/// owner reports without invalidating the other services' readiness stamps.
pub fn listeners(
    children: &BTreeMap<String, Child>,
    endpoints: &[Endpoint],
    ports: &BTreeMap<String, u16>,
) -> Result<BTreeMap<String, VerifiedListener>> {
    renew_listeners(children, endpoints, ports, BTreeMap::new())
}

// Existing handles save descriptor discovery, never a kernel check. A
// changed stamp, missing holder or changed command takes the same full
// verification path as first publication, independently of its siblings.
pub(crate) fn renew_listeners(
    children: &BTreeMap<String, Child>,
    endpoints: &[Endpoint],
    ports: &BTreeMap<String, u16>,
    previous: BTreeMap<String, VerifiedListener>,
) -> Result<BTreeMap<String, VerifiedListener>> {
    validate_bindings(endpoints, ports)?;
    verify_named(children, ports)?;
    let mut result = BTreeMap::new();
    if !previous.is_empty() {
        let current: Vec<_> = endpoints
            .iter()
            .filter_map(|endpoint| {
                let child = children.get(&endpoint.service)?;
                let proof = previous.get(&endpoint.service)?;
                (child.exit.is_none()
                    && !child.stopped
                    && proof.address().port() == endpoint.backend_port
                    && proof.belongs_to(child.identity.as_ref()?)
                    && child.listener.as_ref()? == proof.stamp())
                .then_some((endpoint, child, proof))
            })
            .collect();
        let group = current
            .iter()
            .map(|(_, _, proof)| *proof)
            .collect::<Vec<_>>();
        let checks = VerifiedListener::revalidate_group(&group);
        for ((endpoint, child, proof), valid) in current.into_iter().zip(checks) {
            if valid && command::verify(child).is_ok() {
                result.insert(endpoint.service.clone(), proof.clone());
            }
        }
    }
    let mut failed = None;
    for endpoint in endpoints {
        if result.contains_key(&endpoint.service) {
            continue;
        }
        match ready_listener(children.get(&endpoint.service), endpoint) {
            Ok(Some(proof)) => {
                result.insert(endpoint.service.clone(), proof);
            }
            Ok(None) => {}
            // The leader or socket can vanish at any step in verification.
            // Omit this binding even if a different listener already took
            // its place. Keep the diagnostic if no publication survived.
            Err(_) if matches!(VerifiedListener::bound(endpoint.backend_port), Ok(false)) => {}
            Err(error) => failed = Some(error),
        }
    }
    if result.is_empty()
        && let Some(error) = failed
    {
        return Err(error);
    }
    Ok(result)
}

fn ready_listener(child: Option<&Child>, endpoint: &Endpoint) -> Result<Option<VerifiedListener>> {
    let child = child.filter(|child| child.exit.is_none() && !child.stopped);
    let root = child.and_then(|child| child.identity.as_ref());
    let Some(proof) = pin(&endpoint.service, endpoint.backend_port, root)? else {
        return Ok(None);
    };
    let child = child.context("missing owner of a verified HTTP listener")?;
    let Some(ready) = child.listener.as_ref() else {
        return Ok(None);
    };
    command::verify(child)?;
    ensure!(
        proof.stamp() == ready,
        "service {} listener changed since readiness",
        endpoint.service
    );
    Ok(Some(proof))
}

pub(super) fn pin(
    name: &str,
    port: u16,
    root: Option<&Identity>,
) -> Result<Option<VerifiedListener>> {
    if let Some(root) = root.filter(|root| root.alive()) {
        return VerifiedListener::pin(root, port)
            .map_err(|error| anyhow::anyhow!("service {name} port {port}: {error:#}"));
    }
    ensure!(
        !VerifiedListener::bound(port)?,
        "service {name} port {port} is occupied before launch"
    );
    Ok(None)
}

/// Named ports need not be open. Any actual TCP listener must belong to a
/// single live root from this graph, including on the other address family.
pub(super) fn verify_named(
    children: &BTreeMap<String, Child>,
    ports: &BTreeMap<String, u16>,
) -> Result<()> {
    for (name, port) in ports {
        if !VerifiedListener::bound(*port)
            .map_err(|e| anyhow::anyhow!("named port {name}: {e:#}"))?
        {
            continue;
        }
        let mut failure = None;
        let mut owned = false;
        for child in children
            .values()
            .filter(|child| child.exit.is_none() && !child.stopped)
        {
            let Some(root) = child.identity.as_ref() else {
                continue;
            };
            match VerifiedListener::pin(root, *port) {
                Ok(Some(_)) => {
                    command::verify(child)?;
                    owned = true;
                    break;
                }
                Ok(None) => bail!("named port {name} ({port}) changed during inspection"),
                Err(error) => failure = Some(error),
            }
        }
        if !owned {
            let detail = failure.unwrap_or_else(|| anyhow::anyhow!("no live service"));
            bail!("named port {name} ({port}) has no verified owner: {detail:#}");
        }
    }
    Ok(())
}

/// Only the numeric status is safe to report. A connection or protocol
/// failure is retryable, but uncertain socket ownership must fail the run.
pub(super) fn probe_status(
    proof: &VerifiedListener,
    host: &str,
    path: &str,
) -> Result<Option<u16>> {
    let stream = match TcpStream::connect_timeout(&proof.address(), Duration::from_millis(150)) {
        Ok(stream) => stream,
        Err(_) => {
            proof.revalidate()?;
            return Ok(None);
        }
    };
    proof.verify_connected(&stream)?;
    let status = crate::http::status_on(stream, host, path).ok();
    proof.revalidate()?;
    Ok(status.filter(|code| (100..600).contains(code)))
}
