//! Runs one generation's processes: services, hooks and sharing publishers. Each process gets its
//! own process group and log file. A process starts once its dependencies have started, answered
//! their readiness check or, for hooks, exited 0. Shutdown goes in reverse dependency order.
//!
//! The owner ticks the graph. If the owner dies, the processes keep running, and the next owner
//! adopts them by their recorded birth identity and signals them only while that identity holds.
pub(crate) mod restart;
pub(crate) mod status;
use super::native;
use crate::{
    process::{self, Identity, ListenerStamp, OwnedChild, VerifiedListener},
    project::config::Manifest,
    state::registry::Endpoint,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::os::unix::process::CommandExt;
use std::{
    collections::BTreeMap,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Service,
    Hook,
    /// `--lan` and `--tailscale` publishers, retried when they fail.
    Publisher,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Condition {
    Started,
    Healthy,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    Http {
        port: u16,
        host: String,
        path: String,
    },
    Exec(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Program {
    /// Run with `bash -c`, or `sh -c` where there is no bash.
    Shell(String),
    /// `parcela run -- argv`, run as is.
    Argv(Vec<String>),
    /// Only the host can choose the daemon and the private target.
    Serve {
        daemon: Box<crate::share::Tailnet>,
        port: u16,
        target: String,
    },
}

#[derive(Clone)]
pub struct Node {
    pub(super) launch: Option<Arc<native::Launch>>,
    pub name: String,
    pub kind: Kind,
    pub program: Program,
    pub working_dir: PathBuf,
    /// Complete environment for a native launch, overrides for a v0.14 launch.
    pub env: BTreeMap<String, String>,
    pub depends_on: Vec<(String, Condition)>,
    /// Checked until the service passes its explicit startup readiness check.
    pub probe: Option<Probe>,
    pub max_restarts: u32,
    /// Run when the graph stops, before the process is signaled, for anything the process
    /// started outside its own process group, like containers.
    pub stop: Option<String>,
}

// A launch can include private inputs and user-supplied commands.
impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Node")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("depends_on", &self.depends_on)
            .finish_non_exhaustive()
    }
}

impl Node {
    fn configure(&self, command: &mut Command) -> Result<()> {
        anyhow::ensure!(
            self.launch.is_none(),
            "native commands require durable registration"
        );
        command.current_dir(&self.working_dir);
        if self.kind != Kind::Publisher {
            super::variables::command_env(command, &self.env);
        }
        Ok(())
    }
}

/// The graph for one run of `up`. Commands reach the shell unexpanded, so `$PORT` is each HTTP
/// service's own variable. Hooks run after the services they depend on, and every other service
/// waits for the last hook. `env` is the run's environment; each HTTP service adds its `PORT`.
pub fn plan(
    manifest: &Manifest,
    endpoints: &[Endpoint],
    env: &BTreeMap<String, String>,
    source: &Path,
    runtime: &Path,
    setup: bool,
    shared: &BTreeMap<String, Program>,
) -> Result<Vec<Node>> {
    let mut env = env.clone();
    env.remove("PORT");
    let mut nodes = graph(
        manifest,
        endpoints,
        source,
        runtime,
        setup,
        |name, endpoint| {
            let mut environment = env.clone();
            if let Some(endpoint) = endpoint {
                environment.insert("PORT".into(), endpoint.backend_port.to_string());
            }
            if let Some(process) = manifest.processes.get(name) {
                for (key, value) in &process.env {
                    let resolved = crate::environment::variables::resolve(key, value, &env)?;
                    environment.insert(key.clone(), resolved);
                }
            }
            Ok(environment)
        },
    )?;
    // Concurrent `tailscale serve` changes can lose a race on the serve config, so a failed
    // publisher tries again.
    for (name, command) in shared {
        nodes.push(Node {
            launch: None,
            name: name.clone(),
            kind: Kind::Publisher,
            program: command.clone(),
            working_dir: source.to_owned(),
            env: env.clone(),
            depends_on: Vec::new(),
            probe: None,
            max_restarts: 10,
            stop: None,
        });
    }
    Ok(nodes)
}

/// Build the shared dependency graph while each launch path supplies its
/// own environment and service identities. No commands run during planning.
pub(super) fn graph(
    manifest: &Manifest,
    endpoints: &[Endpoint],
    source: &Path,
    runtime: &Path,
    setup: bool,
    environment: impl Fn(&str, Option<&Endpoint>) -> Result<BTreeMap<String, String>>,
) -> Result<Vec<Node>> {
    let condition = |name: &str| {
        let ready =
            manifest.services.contains_key(name) || manifest.processes[name].healthcheck.is_some();
        if ready {
            Condition::Healthy
        } else {
            Condition::Started
        }
    };
    let mut nodes = Vec::new();
    let mut last_hook = None;
    for (name, hook) in manifest.hooks.iter() {
        if name == "setup" && !setup {
            continue;
        }
        let mut depends_on: Vec<_> = hook
            .depends_on
            .iter()
            .map(|dependency| (dependency.clone(), condition(dependency)))
            .collect();
        if let Some(previous) = last_hook.replace(name) {
            depends_on.push((previous.into(), Condition::Completed));
        }
        // The exit code outlives this owner, so a successor that adopts the hook still learns it.
        let exit = hook_exit(runtime, name);
        let exit = exit
            .to_str()
            .context("non-UTF-8 runtime path")?
            .replace('\'', "'\\''");
        nodes.push(Node {
            launch: None,
            name: name.into(),
            kind: Kind::Hook,
            program: Program::Shell(format!(
                "(\n{}\n)\nstatus=$?\nprintf %s \"$status\" > '{exit}'\nexit \"$status\"",
                hook.command
            )),
            working_dir: source.to_owned(),
            env: environment(name, None)?,
            depends_on,
            probe: None,
            max_restarts: 0,
            stop: None,
        });
    }
    let before_hooks = manifest.hook_dependencies();
    for (name, process) in &manifest.processes {
        let endpoint = endpoints.iter().find(|endpoint| &endpoint.service == name);
        let environment = environment(name, endpoint)?;
        let probe = match (endpoint, &process.healthcheck) {
            (Some(endpoint), _) => Some(Probe::Http {
                port: endpoint.backend_port,
                host: endpoint.hostname.clone(),
                path: manifest.services[name].readiness_path.clone(),
            }),
            (None, Some(healthcheck)) => Some(Probe::Exec(healthcheck.clone())),
            (None, None) => None,
        };
        let mut depends_on: Vec<_> = process
            .depends_on
            .iter()
            .map(|dependency| (dependency.clone(), condition(dependency)))
            .collect();
        if let Some(hook) = last_hook.filter(|_| !before_hooks.contains(name.as_str())) {
            depends_on.push((hook.into(), Condition::Completed));
        }
        nodes.push(Node {
            launch: None,
            name: name.clone(),
            kind: Kind::Service,
            program: Program::Shell(process.command.clone()),
            working_dir: process
                .working_dir
                .as_ref()
                .map_or_else(|| source.to_owned(), |dir| source.join(dir)),
            env: environment,
            depends_on,
            probe,
            max_restarts: 0,
            stop: process.stop.clone(),
        });
    }
    Ok(nodes)
}

/// The one process of `parcela run -- argv`.
pub fn literal(
    service: &str,
    argv: &[String],
    env: &BTreeMap<String, String>,
    source: &Path,
) -> Node {
    Node {
        launch: None,
        name: service.into(),
        kind: Kind::Service,
        program: Program::Argv(argv.to_vec()),
        working_dir: source.to_owned(),
        env: env.clone(),
        depends_on: Vec::new(),
        probe: None,
        max_restarts: 0,
        stop: None,
    }
}

/// Where a hook writes its exit code when it finishes.
pub fn hook_exit(runtime: &Path, name: &str) -> PathBuf {
    runtime.join("hooks").join(format!("{name}.exit"))
}

/// A hook's code from its exit file; unknown for anything else.
fn hook_code(runtime: &Path, node: &Node) -> Option<i32> {
    if node.kind != Kind::Hook {
        return None;
    }
    read_hook_exit(runtime, &node.name)
}

pub(super) fn read_hook_exit(runtime: &Path, name: &str) -> Option<i32> {
    std::fs::read_to_string(hook_exit(runtime, name))
        .ok()?
        .parse()
        .ok()
}

/// What the owner records for each process that started, so a successor can adopt it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Child {
    /// None when the process exited before its identity could be read.
    pub identity: Option<Identity>,
    /// Exactly the sockets that passed HTTP readiness, never an address to dial.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listener: Option<ListenerStamp>,
    /// Known once this owner reaped it, or from a hook's exit file.
    pub exit: Option<i32>,
    pub restarts: u32,
    /// Its `stop` command succeeded, so a successor does not run it again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
    /// Native guardian registration and any running auxiliary commands.
    #[serde(default, skip_serializing_if = "native::Activity::empty")]
    pub native: native::Activity,
}

impl Child {
    pub fn identities(&self) -> impl Iterator<Item = &Identity> {
        self.identity.iter().chain(self.native.identities())
    }
}

/// How long a process has between SIGTERM and SIGKILL.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// How long an exec readiness check may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const PROBE_PERIOD: Duration = Duration::from_secs(1);
const RESTART_BACKOFF: Duration = Duration::from_secs(1);
/// How long a `stop` command may take before its process group is killed.
const STOP_COMMAND_TIMEOUT: Duration = Duration::from_secs(120);

enum State {
    Pending,
    /// Waiting to restart.
    Backoff(Instant),
    Running(Running),
    /// The exit code, unknown for an adopted process that is gone.
    Exited(Option<i32>),
    /// A dependency stopped before it could satisfy this process.
    Skipped,
}
enum Running {
    Own(OwnedChild),
    Adopted,
    Native(native::Task),
}

impl Running {
    fn guard(&self) -> Option<native::Guard> {
        match self {
            Self::Native(task) => Some(task.guard.clone()),
            _ => None,
        }
    }

    fn poll(&mut self) -> Result<Option<Option<i32>>> {
        match self {
            Self::Own(child) => Ok(child.poll()?.map(|status| Some(process::exit_code(status)))),
            Self::Native(task) => task.poll(),
            Self::Adopted => anyhow::bail!("adopted process requires a birth identity"),
        }
    }

    fn abort(self) -> Result<()> {
        match self {
            Self::Own(child) => child.kill_now(),
            Self::Native(mut task) => task.abort()?,
            Self::Adopted => anyhow::bail!("cannot abort a detached command"),
        }
        Ok(())
    }
}

/// A node's `stop` command.
enum Stop {
    Due,
    Running(Running, Instant),
    /// The exit code; `None` when it was killed or could not start.
    Done(Option<i32>),
}

/// Transient observations for the native owner. Never save an unsuccessful
/// listener in Child or include request targets, command text or server bytes.
#[derive(PartialEq)]
enum ProbeFailure {
    NoListener(u16),
    LostListener(u16),
    Http(ListenerStamp, Option<u16>),
    Exec(Option<i32>),
    ExecTimeout,
}

impl std::fmt::Display for ProbeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoListener(port) => write!(f, "no loopback listener on port {port}"),
            Self::LostListener(port) => write!(f, "lost its ready listener on port {port}"),
            Self::Http(_, Some(code)) => {
                write!(f, "readiness check returned HTTP {code} (expected 2xx)")
            }
            Self::Http(_, None) => f.write_str("readiness check received no valid HTTP status"),
            Self::Exec(Some(code)) => write!(f, "readiness check exited with code {code}"),
            Self::Exec(None) => f.write_str("readiness check ended without an exit code"),
            Self::ExecTimeout => write!(
                f,
                "readiness check timed out after {}s",
                PROBE_TIMEOUT.as_secs()
            ),
        }
    }
}

/// A withdrawn HTTP listener cannot become ready again on this command.
/// Give a closing server one brief chance to exit with its own status.
struct LostListener {
    stamp: ListenerStamp,
    since: Instant,
    draining: Option<Instant>,
}

impl LostListener {
    fn new(stamp: ListenerStamp) -> Self {
        Self {
            stamp,
            since: Instant::now(),
            draining: None,
        }
    }
}

struct Slot {
    state: State,
    identity: Option<Identity>,
    started: bool,
    healthy: bool,
    listener: Option<VerifiedListener>,
    lost_listener: Option<LostListener>,
    restarts: u32,
    next_probe: Instant,
    probe: Option<(Running, Instant)>,
    probe_failure: Option<ProbeFailure>,
    terminated: Option<Instant>,
    stop: Stop,
}

impl Slot {
    fn satisfies(&self, condition: Condition) -> bool {
        match condition {
            Condition::Started => self.started,
            Condition::Healthy => self.healthy,
            Condition::Completed => matches!(self.state, State::Exited(Some(0))),
        }
    }

    /// Return whether the owner should publish a new readiness observation.
    fn probe_http(
        &mut self,
        proof: Option<VerifiedListener>,
        port: u16,
        host: &str,
        path: &str,
        now: Instant,
    ) -> Result<bool> {
        let failure = match proof {
            None => Some(ProbeFailure::NoListener(port)),
            // Keep the last result between attempts only for the same socket.
            Some(proof) if now < self.next_probe => match &self.probe_failure {
                Some(ProbeFailure::Http(stamp, _)) if stamp == proof.stamp() => return Ok(false),
                _ => None,
            },
            Some(proof) => {
                self.next_probe = now + PROBE_PERIOD;
                let status = native::probe_status(&proof, host, path)?;
                if matches!(status, Some(200..=299)) {
                    self.probe_failure = None;
                    self.listener = Some(proof);
                    self.healthy = true;
                    return Ok(true);
                }
                Some(ProbeFailure::Http(proof.stamp().clone(), status))
            }
        };
        let changed = self.probe_failure != failure;
        self.probe_failure = failure;
        Ok(changed)
    }

    /// Withdraw a changed listener at once. Only the registered guardian
    /// may stop this command. A new holder of the port is never signalled.
    fn check_http(&mut self, node: &Node, logs: &Path, now: Instant) -> Result<bool> {
        let Some(Probe::Http { port, host, path }) = &node.probe else {
            unreachable!("HTTP service required")
        };
        if self.terminated.is_some() || matches!(self.state, State::Exited(_) | State::Skipped) {
            return Ok(false);
        }
        let mut changed = false;
        if let Some(proof) = &self.listener {
            if proof.revalidate().is_ok() {
                return Ok(false);
            }
            self.lost_listener = Some(LostListener::new(proof.stamp().clone()));
            self.listener = None;
            self.healthy = false;
            changed = true;
        }
        let Some(lost) = &mut self.lost_listener else {
            // Before launch a conflicting listener still fails preparation.
            let root = matches!(self.state, State::Running(_))
                .then_some(self.identity.as_ref())
                .flatten();
            let proof = native::pin(&node.name, *port, root)?;
            return if root.is_some() {
                self.probe_http(proof, *port, host, path, now)
            } else {
                Ok(false)
            };
        };
        self.probe_failure = Some(ProbeFailure::LostListener(*port));
        let State::Running(Running::Native(task)) = &self.state else {
            anyhow::bail!("missing supervised command for {}", node.name)
        };
        if let Some(sent) = lost.draining {
            if sent.elapsed() >= STOP_GRACE {
                task.signal(libc::SIGKILL)?;
            }
            return Ok(false);
        }
        // A new socket or an unsafe bind ends the grace period immediately.
        let closing = if self.restarts < node.max_restarts {
            lost.stamp.closing(*port)
        } else {
            VerifiedListener::bound(*port).map(|bound| !bound)
        };
        if matches!(closing, Ok(true)) && lost.since.elapsed() < RESTART_BACKOFF {
            return Ok(changed);
        }
        if let Ok(mut log) = crate::environment::logs::open(logs, &node.name) {
            use std::io::Write;
            let detail = closing
                .err()
                .map(|e| format!(": {e:#}"))
                .unwrap_or_default();
            let _ = writeln!(
                log,
                "[parcela] {} lost its ready listener on port {port}{detail}. Check the loopback bind and restart this service.",
                node.name
            );
        }
        task.signal(libc::SIGTERM)?;
        lost.draining = Some(now);
        Ok(true)
    }

    // A native service can be stopped for a live replacement. Never
    // mistake the resulting signal for a spontaneous failure.
    fn service_exit(&self, node: &Node) -> Option<ServiceExit> {
        if node.launch.is_some()
            && node.kind == Kind::Service
            && self.terminated.is_none()
            && let State::Exited(code) = self.state
        {
            let issue = match (code, &node.probe) {
                (None, _) => Some(ExitIssue::StatusUnavailable),
                (Some(0), Some(Probe::Http { .. })) => Some(ExitIssue::HttpStopped),
                (Some(0), Some(Probe::Exec(_))) if !self.healthy => {
                    Some(ExitIssue::ProbeIncomplete)
                }
                _ => None,
            };
            return Some(ServiceExit { code, issue });
        }
        None
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExitIssue {
    StatusUnavailable,
    HttpStopped,
    ProbeIncomplete,
}

/// An adopted command can be known to have exited even when its wait
/// status is lost. A clean process exit can also end a required endpoint.
#[derive(Clone, Copy)]
struct ServiceExit {
    code: Option<i32>,
    issue: Option<ExitIssue>,
}

impl ServiceExit {
    fn failure(self, name: &str) -> Option<String> {
        match self.issue {
            Some(ExitIssue::StatusUnavailable) => {
                Some(format!("{name} exited without a recorded status"))
            }
            Some(ExitIssue::HttpStopped) => Some(format!(
                "{name} exited with code 0 and stopped serving HTTP"
            )),
            Some(ExitIssue::ProbeIncomplete) => Some(format!(
                "{name} exited with code 0 before its readiness check passed"
            )),
            None => self
                .code
                .filter(|code| *code != 0)
                .map(|code| exit_message(name, code)),
        }
    }
}

fn exit_message(name: &str, code: i32) -> String {
    if cfg!(feature = "native") && code == 127 {
        return format!(
            "{name} exited with code 127. Check parcela logs for a missing command. To refresh PATH, run parcela up from a terminal in the stopped checkout."
        );
    }
    format!("{name} exited with code {code}")
}

pub struct Supervisor {
    nodes: Vec<Node>,
    slots: Vec<Slot>,
    runtime: PathBuf,
    logs: PathBuf,
    shell: PathBuf,
    stopping: bool,
}
impl Supervisor {
    /// A graph whose processes have not started, in the environment's runtime directory. The
    /// previous run's logs are removed.
    pub fn new(nodes: Vec<Node>, runtime: &Path) -> Result<Self> {
        if native::Launch::scope(&nodes, runtime)?.is_some() {
            native::prepare(&nodes, runtime)?;
        }
        crate::environment::logs::reset(&crate::environment::logs::directory(runtime))?;
        Ok(Self::adopt(nodes, runtime, &BTreeMap::new()))
    }

    /// The graph of a run whose owner died. Recorded processes that are still alive are adopted;
    /// the others count as exited, a hook with the code from its exit file.
    pub fn adopt(nodes: Vec<Node>, runtime: &Path, children: &BTreeMap<String, Child>) -> Self {
        let now = Instant::now();
        let slots = nodes
            .iter()
            .map(|node| {
                let child = children.get(&node.name);
                let activity = child.filter(|_| node.launch.is_some()).map(|c| &c.native);
                let adopt =
                    |guard: &native::Guard| Running::Native(native::Task::adopt(guard.clone()));
                let state = match (child, activity, child.and_then(|c| c.identity.as_ref())) {
                    (None, _, _) => State::Pending,
                    (_, Some(activity), Some(identity)) => State::Running(adopt(&native::Guard {
                        identity: identity.clone(),
                        token: activity.command.unwrap_or_default(),
                    })),
                    (Some(child), _, _) if child.exit.is_some() => State::Exited(child.exit),
                    (_, _, Some(identity)) if identity.alive() => State::Running(Running::Adopted),
                    _ => State::Exited(hook_code(runtime, node)),
                };
                Slot {
                    // A completed worker's check still satisfies dependencies.
                    // Never restore a running process's readiness from disk.
                    healthy: matches!(state, State::Exited(Some(0)))
                        && matches!(node.probe, Some(Probe::Exec(_)))
                        && activity.is_some_and(|a| a.completed_probe && !a.intentional_exit),
                    terminated: (matches!(state, State::Exited(_))
                        && activity.is_some_and(|a| a.intentional_exit))
                    .then_some(now),
                    state,
                    identity: child.and_then(|child| child.identity.clone()),
                    started: child.is_some(),
                    listener: None,
                    lost_listener: activity
                        .and_then(|a| a.lost_listener.as_ref())
                        .cloned()
                        .map(LostListener::new),
                    restarts: child.map_or(0, |child| child.restarts),
                    next_probe: now,
                    probe_failure: None,
                    probe: activity
                        .and_then(|a| a.probe.as_ref())
                        .map(|guard| (adopt(guard), now)),
                    stop: if let Some(guard) = activity.and_then(|a| a.stop.as_ref()) {
                        Stop::Running(adopt(guard), now)
                    } else if activity.is_some_and(|a| a.stop_failed) {
                        Stop::Done(None)
                    } else if child.is_some_and(|child| child.stopped) {
                        Stop::Done(Some(0))
                    } else {
                        Stop::Due
                    },
                }
            })
            .collect();
        let shell = if nodes.iter().any(|node| node.launch.is_some()) {
            PathBuf::from("/bin/sh")
        } else {
            process::on_path("bash").unwrap_or_else(|| "/bin/sh".into())
        };
        Self {
            nodes,
            slots,
            runtime: runtime.to_owned(),
            logs: crate::environment::logs::directory(runtime),
            shell,
            stopping: children
                .values()
                .any(|c| c.native.stop.is_some() || c.native.stop_failed),
        }
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.nodes.iter().map(|node| node.name.as_str())
    }

    /// The processes that started, for the owner record.
    pub fn children(&self) -> BTreeMap<String, Child> {
        self.nodes
            .iter()
            .zip(&self.slots)
            .filter(|(_, slot)| slot.started)
            .map(|(node, slot)| {
                (
                    node.name.clone(),
                    Child {
                        identity: slot.identity.clone(),
                        listener: slot.listener.as_ref().map(|proof| proof.stamp().clone()),
                        exit: match slot.state {
                            State::Exited(code) => code,
                            _ => None,
                        },
                        restarts: slot.restarts,
                        stopped: matches!(slot.stop, Stop::Done(Some(0))),
                        native: native::Activity {
                            completed_probe: node.launch.is_some()
                                && matches!(slot.state, State::Exited(Some(0)))
                                && slot.healthy
                                && matches!(node.probe, Some(Probe::Exec(_))),
                            intentional_exit: node.launch.is_some()
                                && matches!(slot.state, State::Exited(_))
                                && slot.terminated.is_some(),
                            lost_listener: slot
                                .lost_listener
                                .as_ref()
                                .map(|lost| lost.stamp.clone()),
                            command: match &slot.state {
                                State::Running(Running::Native(task)) => Some(task.guard.token),
                                _ => None,
                            },
                            probe: slot.probe.as_ref().and_then(|(running, _)| running.guard()),
                            stop: match &slot.stop {
                                Stop::Running(running, _) => running.guard(),
                                _ => None,
                            },
                            stop_failed: node.launch.is_some()
                                && matches!(slot.stop, Stop::Done(None | Some(1..))),
                        },
                    },
                )
            })
            .collect()
    }

    /// The live processes this graph started, as roots of its process tree.
    pub fn roots(&self) -> Vec<u32> {
        self.slots
            .iter()
            .filter(|slot| matches!(slot.state, State::Running(_)))
            .filter_map(|slot| slot.identity.as_ref().map(|identity| identity.pid))
            .collect()
    }

    /// The route alone is insufficient while a foreground publisher is
    /// backing off, or after a daemon identity change prevented respawn.
    pub(super) fn serve_running(&self, count: usize) -> bool {
        self.nodes
            .iter()
            .zip(&self.slots)
            .filter(|(node, slot)| {
                matches!(node.program, Program::Serve { .. })
                    && matches!(slot.state, State::Running(_))
                    && slot.terminated.is_none()
            })
            .count()
            == count
    }

    /// Advances the graph once: reaps exits, restarts publishers, checks readiness, starts what
    /// is unblocked and skips what never can start. Calls `started` right after each spawn, so the
    /// owner records a process before the next one starts. For native jobs
    /// this must commit durably before returning, including while stopping.
    /// The gate releases no project code until that callback succeeds.
    pub fn tick(&mut self, mut started: impl FnMut(&Self) -> Result<()>) -> Result<bool> {
        let mut changed = self.reap()?;
        let launch = native::Launch::scope(&self.nodes, &self.runtime)?;
        if self.stopping {
            return Ok(self.stop_tick(&mut started)? || changed);
        }
        let now = Instant::now();
        for slot in &mut self.slots {
            if let State::Backoff(until) = slot.state
                && now >= until
            {
                slot.state = State::Pending;
            }
        }
        if let Some(launch) = launch {
            native::verify_named(&self.children(), &launch.ports)?;
        }
        changed |= self.probe(&mut started)?;
        loop {
            let mut progressed = false;
            for index in 0..self.nodes.len() {
                if !matches!(self.slots[index].state, State::Pending) {
                    continue;
                }
                match self.blocked(index) {
                    Some(true) => {
                        self.slots[index].state = State::Skipped;
                        progressed = true;
                    }
                    Some(false) => {}
                    None => {
                        self.spawn(index, &mut started)?;
                        progressed = true;
                    }
                }
            }
            if !progressed {
                break;
            }
            changed = true;
        }
        Ok(changed)
    }

    /// `None` when every dependency is satisfied, `Some(true)` when one never can be.
    fn blocked(&self, index: usize) -> Option<bool> {
        let mut waiting = false;
        for (dependency, condition) in &self.nodes[index].depends_on {
            let Some(position) = self.position(dependency) else {
                return Some(true);
            };
            let slot = &self.slots[position];
            if slot.satisfies(*condition) {
                continue;
            }
            if matches!(slot.state, State::Exited(_) | State::Skipped) {
                return Some(true);
            }
            waiting = true;
        }
        waiting.then_some(false)
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.nodes.iter().position(|node| node.name == name)
    }

    fn spawn(&mut self, index: usize, started: &mut impl FnMut(&Self) -> Result<()>) -> Result<()> {
        let node = &self.nodes[index];
        if node.launch.is_some() {
            let Program::Shell(script) = &node.program else {
                anyhow::bail!("unsupported native command");
            };
            // A final hook preserves the preceding service logs. Use a key
            // outside the project service namespace, even for a project
            // with a service literally named teardown.
            let log_name = if node.kind == Kind::Hook && node.name == "teardown" {
                "hooks_teardown"
            } else {
                &node.name
            };
            let log = crate::environment::logs::open(&self.logs, log_name)?;
            let (task, gate) = native::Task::launch(node, script, Some(log))?;
            let slot = &mut self.slots[index];
            let was_started = slot.started;
            slot.identity = Some(task.guard.identity.clone());
            slot.healthy = false;
            slot.listener = None;
            slot.lost_listener = None;
            slot.probe_failure = None;
            slot.started = true;
            slot.state = State::Running(Running::Native(task));
            if let Err(error) = self.authorize(gate, started) {
                let slot = &mut self.slots[index];
                slot.started = was_started;
                slot.identity = None;
                slot.state = State::Exited(None);
                return Err(error);
            }
            return Ok(());
        }
        let mut command = match &node.program {
            Program::Shell(script) => {
                let mut command = Command::new(&self.shell);
                command.arg("-c").arg(script);
                command
            }
            Program::Serve {
                daemon,
                port,
                target,
            } => match daemon.publisher(*port, target) {
                Ok(command) => command,
                Err(error) if self.slots[index].restarts > 0 => {
                    crate::paint::Paint::note(&format!("{} withdrawn: {error}", node.name));
                    self.slots[index].state = State::Exited(Some(1));
                    return started(self);
                }
                Err(error) => return Err(error),
            },
            Program::Argv(argv) => {
                let mut command = Command::new(
                    argv.first()
                        .context("literal command argv required after --")?,
                );
                command.args(&argv[1..]);
                command
            }
        };
        node.configure(&mut command)?;
        let log = crate::environment::logs::open(&self.logs, &node.name)?;
        let child = OwnedChild::spawn_logged(&mut command, log)
            .with_context(|| format!("start {}", node.name))?;
        let identity = Identity::read(child.id())?;
        let slot = &mut self.slots[index];
        slot.identity = identity;
        slot.healthy = false;
        slot.listener = None;
        slot.started = true;
        slot.state = State::Running(Running::Own(child));
        started(self)
    }

    fn authorize(
        &self,
        gate: native::Gate,
        started: &mut impl FnMut(&Self) -> Result<()>,
    ) -> Result<()> {
        started(self)?;
        gate.release()
    }

    /// Records the processes that exited since the last tick.
    fn reap(&mut self) -> Result<bool> {
        let mut changed = false;
        for (node, slot) in self.nodes.iter().zip(&mut self.slots) {
            let exit = match &mut slot.state {
                State::Running(running @ (Running::Own(_) | Running::Native(_))) => running
                    .poll()?
                    .map(|code| code.or_else(|| hook_code(&self.runtime, node))),
                State::Running(Running::Adopted) => {
                    (!slot.identity.as_ref().is_some_and(Identity::alive))
                        .then(|| hook_code(&self.runtime, node))
                }
                _ => continue,
            };
            let Some(code) = exit else {
                // An unprobed worker is ready only after we have observed it
                // running on a subsequent tick. Spawning the shell can succeed
                // even when its command immediately fails.
                if node.kind == Kind::Service && node.probe.is_none() {
                    slot.healthy = true;
                }
                continue;
            };
            changed = true;
            let listener_fault = slot
                .lost_listener
                .as_ref()
                .is_some_and(|lost| lost.draining.is_some());
            if node.launch.is_some() {
                slot.identity = None;
                // A stop command can end the service before we signal it.
                if self.stopping && node.kind == Kind::Service {
                    slot.terminated.get_or_insert_with(Instant::now);
                }
                // A completed, successful exec check can unblock a later
                // dependent. Never retain health from a failed command.
                slot.healthy = slot.terminated.is_none()
                    && code == Some(0)
                    && slot.healthy
                    && matches!(node.probe, Some(Probe::Exec(_)));
                slot.lost_listener = None;
                slot.probe_failure = None;
            }
            if let Some((child, _)) = slot.probe.take() {
                child.abort()?;
            }
            if slot.listener.take().is_some() {
                slot.healthy = false;
            }
            if !self.stopping
                && !listener_fault
                && slot.terminated.is_none()
                && code != Some(0)
                && slot.restarts < node.max_restarts
            {
                slot.restarts += 1;
                slot.state = State::Backoff(Instant::now() + RESTART_BACKOFF);
                continue;
            }
            slot.state = State::Exited(code);
            if !self.stopping && node.kind == Kind::Publisher && code != Some(0) {
                crate::paint::Paint::note(&format!(
                    "{} stopped after {} restarts; that share is no longer published",
                    node.name, slot.restarts
                ));
            }
            if !self.stopping && node.kind == Kind::Service {
                let failure = slot
                    .service_exit(node)
                    .and_then(|exit| exit.failure(&node.name));
                let failed = failure.is_some();
                let message = failure.unwrap_or_else(|| match code {
                    Some(code) => exit_message(&node.name, code),
                    None => format!("{} exited", node.name),
                });
                crate::paint::Paint::note(&message);
                // Failure to append a diagnostic must not stop siblings.
                if failed
                    && let Ok(mut log) = crate::environment::logs::open(&self.logs, &node.name)
                {
                    use std::io::Write;
                    let _ = writeln!(log, "[parcela] {message}");
                }
            }
        }
        Ok(changed)
    }

    /// Checks explicit readiness of running processes until each first passes.
    fn probe(&mut self, record: &mut impl FnMut(&Self) -> Result<()>) -> Result<bool> {
        let mut changed = false;
        let now = Instant::now();
        for index in 0..self.nodes.len() {
            let awaited = self.nodes[index].probe.is_some()
                || self.nodes.iter().zip(&self.slots).any(|(node, slot)| {
                    matches!(slot.state, State::Pending)
                        && node.depends_on.iter().any(|(name, condition)| {
                            *name == self.nodes[index].name && *condition == Condition::Healthy
                        })
                });
            let node = &self.nodes[index];
            let slot = &mut self.slots[index];
            if node.launch.is_some() && matches!(node.probe, Some(Probe::Http { .. })) {
                changed |= slot.check_http(node, &self.logs, now)?;
                continue;
            }
            // An already-ready native worker can have a request-specific
            // probe. Restart polls it, while reap and stop still drain it.
            if node.launch.is_some() && slot.healthy {
                continue;
            }
            if slot.healthy || !awaited || !matches!(slot.state, State::Running(_)) {
                if let Some((child, _)) = slot.probe.take() {
                    child.abort()?;
                    changed |= node.launch.is_some();
                }
                continue;
            }
            if let Some((child, started)) = &mut slot.probe {
                if let Some(status) = child.poll()? {
                    slot.healthy = status == Some(0);
                    if node.launch.is_some() && !slot.healthy {
                        slot.probe_failure = Some(ProbeFailure::Exec(status));
                    }
                    slot.probe = None;
                    changed |= node.launch.is_some();
                } else if started.elapsed() >= PROBE_TIMEOUT
                    && let Some((child, _)) = slot.probe.take()
                {
                    child.abort()?;
                    if node.launch.is_some() {
                        slot.probe_failure = Some(ProbeFailure::ExecTimeout);
                    }
                    changed |= node.launch.is_some();
                }
                continue;
            }
            if now < slot.next_probe {
                continue;
            }
            slot.next_probe = now + PROBE_PERIOD;
            match &node.probe {
                Some(Probe::Http { port, host, path }) => {
                    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, *port));
                    let v6 = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, *port));
                    slot.healthy = crate::http::readiness(address, host, path)
                        .or_else(|_| crate::http::readiness(v6, host, path))
                        .unwrap_or(false);
                }
                Some(Probe::Exec(check)) if node.launch.is_some() => {
                    let (task, gate) = native::Task::launch(node, check, None)?;
                    slot.probe_failure = None;
                    slot.probe = Some((Running::Native(task), now));
                    self.authorize(gate, record)?;
                    changed = true;
                }
                Some(Probe::Exec(check)) => {
                    let mut command = Command::new(&self.shell);
                    command
                        .arg("-c")
                        .arg(check)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .process_group(0);
                    node.configure(&mut command)?;
                    let child =
                        OwnedChild::from_child(command.spawn().context("start a readiness check")?);
                    slot.probe = Some((Running::Own(child), now));
                }
                None => {}
            }
        }
        Ok(changed)
    }

    /// Processes still awaiting startup, explicit readiness, or hook completion.
    pub fn waiting(&self) -> Vec<String> {
        self.nodes
            .iter()
            .zip(&self.slots)
            .filter_map(|(node, slot)| {
                let ready = match &slot.state {
                    // Native command completion is final even if a replacement
                    // owner could not collect an exit code. See failure().
                    State::Exited(_) if slot.service_exit(node).is_some() => return None,
                    State::Exited(Some(0)) => node.probe.is_none() || slot.healthy,
                    State::Running(_) => node.kind == Kind::Publisher || slot.healthy,
                    _ => false,
                };
                (!ready).then(|| match &slot.probe_failure {
                    Some(failure) if slot.terminated.is_none() => {
                        format!("{}: {failure}", node.name)
                    }
                    _ => format!("{}: waiting for startup or healthcheck", node.name),
                })
            })
            .collect()
    }

    /// Whether a hook is running. One still waiting for a dependency does not count, so the
    /// readiness timeout still covers a dependency that never becomes ready.
    pub fn hooks_running(&self) -> bool {
        self.nodes
            .iter()
            .zip(&self.slots)
            .any(|(node, slot)| node.kind == Kind::Hook && matches!(slot.state, State::Running(_)))
    }

    /// Startup failures, or a native service that failed after readiness.
    /// A late failure degrades a native run while its siblings keep serving.
    /// A literal `run` reports its exit code through `finished` instead.
    pub fn failure(&self, starting: bool) -> Option<String> {
        self.nodes.iter().zip(&self.slots).find_map(|(node, slot)| {
            let dependency = || {
                node.depends_on
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .find(|name| {
                        self.position(name).is_some_and(|position| {
                            matches!(
                                self.slots[position].state,
                                State::Exited(_) | State::Skipped
                            )
                        })
                    })
                    .unwrap_or("a dependency")
                    .to_owned()
            };
            match (node.kind, &slot.state) {
                (Kind::Hook, State::Exited(Some(0))) => None,
                (Kind::Hook, State::Exited(Some(127))) if node.launch.is_some() => {
                    Some(exit_message(&format!("hooks.{}", node.name), 127))
                }
                (Kind::Hook, State::Exited(Some(code))) => Some(format!(
                    "hooks.{} failed with exit code {code}; its output is above",
                    node.name
                )),
                (Kind::Hook, State::Exited(None)) => {
                    Some(format!("hooks.{} stopped before it finished", node.name))
                }
                (Kind::Hook, State::Skipped) => Some(format!(
                    "hooks.{} did not run because {} stopped",
                    node.name,
                    dependency()
                )),
                (Kind::Service, State::Exited(_)) if node.launch.is_some() && !self.stopping => {
                    slot.service_exit(node)?.failure(&node.name)
                }
                _ if !starting || matches!(node.program, Program::Argv(_)) => None,
                // A one-shot process, like an asset build, may finish during startup.
                (Kind::Service, State::Exited(Some(0) | None))
                    if node.probe.is_none()
                        || (matches!(node.probe, Some(Probe::Exec(_))) && slot.healthy) =>
                {
                    None
                }
                (Kind::Service, State::Exited(code)) => Some(format!(
                    "{} exited{} before it was ready; its output is above",
                    node.name,
                    code.map(|code| format!(" with code {code}"))
                        .unwrap_or_default()
                )),
                (Kind::Service, State::Skipped) => Some(format!(
                    "{} did not start because {} stopped",
                    node.name,
                    dependency()
                )),
                _ => None,
            }
        })
    }

    /// The exit code once every process has exited and, while stopping, every `stop` command
    /// finished: a literal `run`'s own, else the first nonzero one.
    pub fn finished(&self) -> Option<i32> {
        if !self
            .slots
            .iter()
            .all(|slot| matches!(slot.state, State::Exited(_) | State::Skipped))
            || (self.stopping && (0..self.nodes.len()).any(|index| self.stop_due(index)))
        {
            return None;
        }
        let codes = self
            .nodes
            .iter()
            .zip(&self.slots)
            .filter_map(|(node, slot)| match slot.state {
                State::Exited(code) => Some((node, code.unwrap_or(1))),
                _ => None,
            });
        let mut first = 0;
        for (node, code) in codes {
            if matches!(node.program, Program::Argv(_)) {
                return Some(code);
            }
            if first == 0 {
                first = code;
            }
        }
        Some(first)
    }

    /// Stops starting processes and begins the ordered shutdown, which `tick` carries on.
    pub fn stop(&mut self) {
        self.stopping = true;
        for slot in &mut self.slots {
            slot.listener = None;
        }
    }

    /// Whether a node still has to run its `stop` command: it has one, started and has not
    /// finished stopping.
    fn stop_due(&self, index: usize) -> bool {
        let slot = &self.slots[index];
        self.nodes[index].stop.is_some()
            && slot.started
            && matches!(slot.stop, Stop::Due | Stop::Running(..))
    }

    /// Only for a deliberate, run-checked retry by the native owner. Keep
    /// successful stops recorded. Never put a service back into Pending.
    pub(crate) fn retry_failed_stops(&mut self) {
        self.stop();
        for slot in &mut self.slots {
            if matches!(slot.stop,Stop::Done(code) if code!=Some(0)) {
                slot.stop = Stop::Due;
            }
        }
    }

    /// Why a `stop` command did not finish the shutdown, once the graph stopped.
    pub fn stop_failure(&self) -> Option<String> {
        self.nodes
            .iter()
            .zip(&self.slots)
            .find_map(|(node, slot)| match slot.stop {
                Stop::Done(Some(0)) | Stop::Due | Stop::Running(..) => None,
                Stop::Done(Some(code)) => Some(format!(
                    "services.{}.stop failed with exit code {code}; see parcela logs {}",
                    node.name, node.name
                )),
                Stop::Done(None) => Some(format!(
                    "services.{}.stop did not finish; see parcela logs {}",
                    node.name, node.name
                )),
            })
    }

    /// Starts, polls or times out a node's `stop` command. Returns whether it finished.
    fn stop_command(
        &mut self,
        index: usize,
        record: &mut impl FnMut(&Self) -> Result<()>,
    ) -> Result<bool> {
        let node = &self.nodes[index];
        let slot = &mut self.slots[index];
        if let Stop::Running(child, started) = &mut slot.stop {
            let code = match child.poll()? {
                Some(code) => code,
                None if started.elapsed() < STOP_COMMAND_TIMEOUT => return Ok(false),
                None => None,
            };
            if let Stop::Running(child, _) = std::mem::replace(&mut slot.stop, Stop::Done(code))
                && code.is_none()
            {
                child.abort()?;
            }
            return Ok(true);
        }
        if node.launch.is_some() {
            let log = crate::environment::logs::open(&self.logs, &node.name)?;
            let script = node.stop.as_deref().context("missing stop command")?;
            let (task, gate) = native::Task::launch(node, script, Some(log))?;
            slot.stop = Stop::Running(Running::Native(task), Instant::now());
            self.authorize(gate, record)?;
            return Ok(true);
        }
        let mut command = Command::new(&self.shell);
        command
            .arg("-c")
            .arg(node.stop.as_deref().unwrap_or_default());
        let spawned = node
            .configure(&mut command)
            .and_then(|_| crate::environment::logs::open(&self.logs, &node.name))
            .and_then(|log| OwnedChild::spawn_logged(&mut command, log));
        slot.stop = match spawned {
            Ok(child) => Stop::Running(Running::Own(child), Instant::now()),
            Err(error) => {
                crate::paint::Paint::note(&format!(
                    "could not run services.{}.stop: {error:#}",
                    node.name
                ));
                Stop::Done(None)
            }
        };
        Ok(matches!(slot.stop, Stop::Done(_)))
    }

    /// Stops each process once nothing that depends on it is still running or stopping: first
    /// its `stop` command, if it has one, then SIGTERM, and SIGKILL after the grace period. A
    /// process that already exited still gets its `stop` command. Returns whether the record
    /// changed.
    fn stop_tick(&mut self, record: &mut impl FnMut(&Self) -> Result<()>) -> Result<bool> {
        let mut changed = false;
        for slot in &mut self.slots {
            if matches!(slot.probe, Some((Running::Native(_), _)))
                && let Some((probe, _)) = slot.probe.take()
            {
                probe.abort()?;
                changed = true;
            }
            if matches!(slot.state, State::Pending | State::Backoff(_)) {
                slot.state = State::Skipped;
                changed = true;
            }
        }
        for index in 0..self.nodes.len() {
            let running = matches!(self.slots[index].state, State::Running(_));
            if !running && !self.stop_due(index) {
                continue;
            }
            let name = &self.nodes[index].name;
            let dependents_active = (0..self.nodes.len()).any(|other| {
                self.nodes[other]
                    .depends_on
                    .iter()
                    .any(|(dependency, _)| dependency == name)
                    && (matches!(self.slots[other].state, State::Running(_))
                        || self.stop_due(other))
            });
            if dependents_active {
                continue;
            }
            if self.stop_due(index) {
                changed |= self.stop_command(index, record)?;
                continue;
            }
            let slot = &mut self.slots[index];
            let signal = match slot.terminated {
                None => libc::SIGTERM,
                Some(sent) if sent.elapsed() >= STOP_GRACE => libc::SIGKILL,
                Some(_) => continue,
            };
            if signal == libc::SIGTERM {
                slot.terminated = Some(Instant::now());
            }
            match &mut slot.state {
                State::Running(Running::Own(child)) => {
                    let _ = child.signal(signal, true);
                }
                State::Running(Running::Native(task)) => task.signal(signal)?,
                State::Running(Running::Adopted) => {
                    if let Some(identity) = &slot.identity {
                        process::signal_verified(identity, signal, true)?;
                    }
                }
                _ => {}
            }
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, script: &str, depends_on: &[(&str, Condition)]) -> Node {
        Node {
            launch: None,
            name: name.into(),
            kind: if name.starts_with("hook") {
                Kind::Hook
            } else {
                Kind::Service
            },
            program: Program::Shell(script.into()),
            working_dir: std::env::temp_dir(),
            env: BTreeMap::new(),
            depends_on: depends_on
                .iter()
                .map(|(name, condition)| ((*name).into(), *condition))
                .collect(),
            probe: None,
            max_restarts: 0,
            stop: None,
        }
    }

    fn run_until(supervisor: &mut Supervisor, done: impl Fn(&Supervisor) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(supervisor) {
            assert!(Instant::now() < deadline, "graph did not settle");
            supervisor.tick(|_| Ok(())).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn hooks_gate_services_and_a_failed_hook_skips_them() {
        let temp = tempfile::TempDir::new().unwrap();
        let logs = crate::environment::logs::directory(temp.path());
        let mut supervisor = Supervisor::new(
            vec![
                node("hook-a", "echo prepared", &[]),
                node("hook-b", "exit 3", &[("hook-a", Condition::Completed)]),
                node("web", "sleep 30", &[("hook-b", Condition::Completed)]),
            ],
            temp.path(),
        )
        .unwrap();
        run_until(&mut supervisor, |s| s.finished().is_some());
        assert_eq!(
            supervisor.failure(true).unwrap(),
            "hooks.hook-b failed with exit code 3; its output is above"
        );
        assert_eq!(supervisor.list()["services"][2]["status"], "skipped");
        assert_eq!(
            crate::environment::logs::tail(&logs, "hook-a", 5).unwrap(),
            ["prepared"]
        );
    }

    #[test]
    fn a_healthy_dependency_starts_its_dependents_and_shutdown_reverses_the_order() {
        let temp = tempfile::TempDir::new().unwrap();
        let ready = temp.path().join("web-ready");
        let order = temp.path().join("order");
        let mut db = node(
            "db",
            "trap 'echo db >> order; exit 0' TERM; : > db-ready; while :; do sleep 0.05; done",
            &[],
        );
        db.working_dir = temp.path().to_owned();
        db.probe = Some(Probe::Exec("test -f db-ready".into()));
        let mut web = node(
            "web",
            "trap 'echo web >> order; exit 0' TERM; : > web-ready; while :; do sleep 0.05; done",
            &[("db", Condition::Healthy)],
        );
        web.working_dir = temp.path().to_owned();
        let mut supervisor = Supervisor::new(vec![db, web], temp.path()).unwrap();
        // A PID can be visible before the shell has installed its TERM trap.
        run_until(&mut supervisor, |s| s.roots().len() == 2 && ready.exists());
        supervisor.stop();
        run_until(&mut supervisor, |s| s.finished().is_some());
        assert_eq!(std::fs::read_to_string(&order).unwrap(), "web\ndb\n");
        assert_eq!(supervisor.finished(), Some(0));
    }

    #[test]
    fn a_dependent_restart_requires_fresh_readiness_after_adoption() {
        let temp = tempfile::TempDir::new().unwrap();
        let ready = temp.path().join("ready");
        std::fs::write(&ready, "").unwrap();
        let mut db = node("db", "exec sleep 30", &[]);
        db.working_dir = temp.path().to_owned();
        db.probe = Some(Probe::Exec("test -f ready".into()));
        let mut worker = node(
            "worker",
            "echo started >> starts",
            &[("db", Condition::Healthy)],
        );
        worker.working_dir = temp.path().to_owned();
        let mut first = Supervisor::new(vec![db, worker], temp.path()).unwrap();
        run_until(&mut first, |s| {
            matches!(s.slots[1].state, State::Exited(Some(0)))
        });

        std::fs::remove_file(&ready).unwrap();
        let mut recovered = Supervisor::adopt(first.nodes.clone(), temp.path(), &first.children());
        run_until(&mut recovered, |s| s.slots[0].probe.is_some());
        run_until(&mut recovered, |s| s.slots[0].probe.is_none());
        assert_eq!(recovered.list()["services"][0]["status"], "running");
        assert_eq!(recovered.list()["services"][1]["restartable"], false);
        assert!(recovered.prepare_restart("worker").is_err());

        std::fs::write(ready, "").unwrap();
        run_until(&mut recovered, |s| s.slots[0].healthy);
        assert_eq!(recovered.list()["services"][1]["restartable"], true);
        let mut restart = recovered.prepare_restart("worker").unwrap();
        // A dependency can lose readiness while the old group drains.
        recovered.slots[0].healthy = false;
        assert_eq!(
            recovered
                .advance_restart(&mut restart)
                .unwrap_err()
                .to_string(),
            "dependency db is not ready"
        );
        assert!(!restart.spawned);
        assert_eq!(
            std::fs::read_to_string(temp.path().join("starts")).unwrap(),
            "started\n"
        );

        run_until(&mut recovered, |s| s.slots[0].healthy);
        let mut retry = recovered.prepare_restart("worker").unwrap();
        recovered.advance_restart(&mut retry).unwrap();
        run_until(&mut recovered, |s| {
            matches!(s.slots[1].state, State::Exited(Some(0)))
        });
        assert_eq!(
            std::fs::read_to_string(temp.path().join("starts")).unwrap(),
            "started\nstarted\n"
        );
        first.stop();
        run_until(&mut first, |s| s.finished().is_some());
    }

    #[test]
    fn a_started_service_must_still_be_running_for_a_dependent_restart() {
        let temp = tempfile::TempDir::new().unwrap();
        let mut supervisor = Supervisor::new(
            vec![
                node("db", "exit 0", &[]),
                node("worker", "exit 0", &[("db", Condition::Started)]),
            ],
            temp.path(),
        )
        .unwrap();
        run_until(&mut supervisor, |s| s.finished().is_some());
        assert_eq!(supervisor.children()["worker"].exit, Some(0));
        assert_eq!(
            supervisor.restart_index("worker").unwrap_err().to_string(),
            "dependency db has stopped"
        );
    }

    #[test]
    fn startup_failures_count_only_until_the_run_is_ready() {
        let temp = tempfile::TempDir::new().unwrap();
        let mut web = node("web", "exit 2", &[]);
        web.probe = Some(Probe::Http {
            port: 1,
            host: "web.localhost".into(),
            path: "/".into(),
        });
        let build = node("build", "true", &[]);
        let mut supervisor = Supervisor::new(vec![web, build], temp.path()).unwrap();
        run_until(&mut supervisor, |s| s.finished().is_some());
        assert_eq!(
            supervisor.failure(true).unwrap(),
            "web exited with code 2 before it was ready; its output is above"
        );
        assert_eq!(supervisor.failure(false), None);
        assert!(
            supervisor
                .children()
                .values()
                .all(|child| child.exit.is_some())
        );
    }

    #[test]
    fn a_hook_waiting_for_its_dependency_is_not_running() {
        let temp = tempfile::TempDir::new().unwrap();
        let mut db = node("db", "sleep 30", &[]);
        db.probe = Some(Probe::Exec("false".into()));
        let mut supervisor = Supervisor::new(
            vec![db, node("hook-a", "true", &[("db", Condition::Healthy)])],
            temp.path(),
        )
        .unwrap();
        run_until(&mut supervisor, |s| s.roots().len() == 1);
        assert!(!supervisor.hooks_running());
        supervisor.stop();
        run_until(&mut supervisor, |s| s.finished().is_some());
    }

    #[test]
    fn a_publisher_restarts_after_a_failure_up_to_its_limit() {
        let temp = tempfile::TempDir::new().unwrap();
        let mut publisher = node("parcela-lan-web", "exit 1", &[]);
        publisher.kind = Kind::Publisher;
        publisher.max_restarts = 2;
        let mut supervisor = Supervisor::new(vec![publisher], temp.path()).unwrap();
        run_until(&mut supervisor, |s| s.finished().is_some());
        assert_eq!(supervisor.children()["parcela-lan-web"].restarts, 2);
    }

    #[test]
    fn an_adopted_process_is_stopped_through_its_verified_group() {
        let temp = tempfile::TempDir::new().unwrap();
        let mut first = Supervisor::new(vec![node("web", "sleep 30", &[])], temp.path()).unwrap();
        run_until(&mut first, |s| s.roots().len() == 1);
        let children = first.children();
        let identity = children["web"].identity.clone().unwrap();
        // The first owner "dies" without stopping its child.
        for slot in &mut first.slots {
            if let State::Running(Running::Own(child)) =
                std::mem::replace(&mut slot.state, State::Skipped)
            {
                child.detach();
            }
        }
        let mut second =
            Supervisor::adopt(vec![node("web", "sleep 30", &[])], temp.path(), &children);
        assert_eq!(second.roots(), [identity.pid]);
        second.stop();
        run_until(&mut second, |s| s.finished().is_some());
        assert!(!identity.alive());
    }

    #[test]
    fn a_stop_command_runs_after_its_dependents_stopped_and_before_the_signal() {
        let temp = tempfile::TempDir::new().unwrap();
        let order = temp.path().join("order");
        // Each shell marks itself ready once its trap is set, so the signal cannot arrive first.
        let script = |name: &str| {
            format!(
                "trap 'echo {name} >> {}; exit 0' TERM; touch {}; while :; do sleep 0.05; done",
                order.display(),
                temp.path().join(format!("{name}.ready")).display()
            )
        };
        let mut db = node("db", &script("db"), &[]);
        db.stop = Some(format!("echo stop >> {}", order.display()));
        let web = node("web", &script("web"), &[("db", Condition::Started)]);
        let mut supervisor = Supervisor::new(vec![db, web], temp.path()).unwrap();
        let ready = |name: &str| temp.path().join(format!("{name}.ready")).exists();
        run_until(&mut supervisor, |_| ready("db") && ready("web"));
        supervisor.stop();
        run_until(&mut supervisor, |s| s.finished().is_some());
        assert_eq!(std::fs::read_to_string(&order).unwrap(), "web\nstop\ndb\n");
        assert!(supervisor.children()["db"].stopped);
        assert_eq!(supervisor.stop_failure(), None);
    }

    #[test]
    fn a_service_that_already_exited_still_runs_its_stop_command() {
        let temp = tempfile::TempDir::new().unwrap();
        let marker = temp.path().join("stopped");
        let mut deps = node("deps", "exit 0", &[]);
        deps.stop = Some(format!("touch {}", marker.display()));
        let mut supervisor = Supervisor::new(vec![deps], temp.path()).unwrap();
        run_until(&mut supervisor, |s| s.finished().is_some());
        assert!(!marker.exists());
        supervisor.stop();
        run_until(&mut supervisor, |s| s.finished().is_some());
        assert!(marker.exists());
    }

    #[test]
    fn a_failed_stop_command_is_reported_and_runs_again_for_a_successor() {
        let temp = tempfile::TempDir::new().unwrap();
        let attempts = temp.path().join("attempts");
        let deps = || {
            let mut deps = node("deps", "exit 0", &[]);
            deps.stop = Some(format!(
                "echo try >> {0}; test $(wc -l < {0}) -ge 2",
                attempts.display()
            ));
            deps
        };
        let mut first = Supervisor::new(vec![deps()], temp.path()).unwrap();
        run_until(&mut first, |s| s.finished().is_some());
        first.stop();
        run_until(&mut first, |s| s.finished().is_some());
        assert_eq!(
            first.stop_failure().unwrap(),
            "services.deps.stop failed with exit code 1; see parcela logs deps"
        );
        let children = first.children();
        assert!(!children["deps"].stopped);
        let mut second = Supervisor::adopt(vec![deps()], temp.path(), &children);
        second.stop();
        run_until(&mut second, |s| s.finished().is_some());
        assert_eq!(second.stop_failure(), None);
        let children = second.children();
        assert!(children["deps"].stopped);
        let mut third = Supervisor::adopt(vec![deps()], temp.path(), &children);
        third.stop();
        run_until(&mut third, |s| s.finished().is_some());
        assert_eq!(
            std::fs::read_to_string(&attempts).unwrap().lines().count(),
            2
        );
    }
}
