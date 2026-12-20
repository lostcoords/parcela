//! A workspace owner runs independently of the CLI, account agent and edge.
//! It holds the lock and records process identities before commands are
//! released. Its only control input is a run-scoped stop or restart request.
use super::{
    catalog::{self, Catalog, Launch},
    inputs::Inputs,
};
use crate::{
    environment::{
        native,
        supervisor::{
            Child, Supervisor,
            status::{ProcessList, Service},
        },
    },
    machine::{
        data, ipc,
        policy::{self, Account, Machine},
    },
    process::{self, Identity, Signals},
    project::config::Manifest,
    state::private::{self, Lock},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

const MAX_ERROR_BYTES: usize = 4096;

fn readiness_timeout(waiting: &[String]) -> String {
    let mut reason = String::from("readiness_timeout: ");
    for (index, row) in waiting.iter().enumerate() {
        if index > 0 {
            reason.push_str(", ");
        }
        // Keep complete rows and leave room for the count of omitted services.
        if reason.len() + row.len() + 32 > MAX_ERROR_BYTES {
            reason.push_str(&format!("and {} more", waiting.len() - index));
            break;
        }
        reason.push_str(row);
    }
    reason
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Starting,
    Ready,
    Degraded,
    Stopping,
    Stopped,
    Failed,
    CleanupFailed,
    Uncertain,
}

impl Phase {
    pub fn done(self) -> bool {
        matches!(self, Self::Stopped | Self::Failed)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub run: Uuid,
    pub owner: Identity,
    pub lock: private::Identity,
    pub observed: u64,
    pub phase: Phase,
    pub reached_ready: bool,
    /// Only the supervising owner can attest that the hook exited before
    /// cancellation. A trapped signal can make a cancelled child exit zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) teardown_exit: Option<i32>,
    #[serde(default)]
    compose_owed: bool,
    pub children: BTreeMap<String, Child>,
    processes: Option<ProcessList>,
    pub waiting: Vec<String>,
    pub error: Option<String>,
    pub replacing: Option<String>,
    pub withdrawal: Option<Uuid>,
}

impl Report {
    pub(super) fn starting(run: Uuid, lock: &Lock) -> Result<Self> {
        Ok(Self {
            run,
            owner: Identity::read(std::process::id())?.context("unknown_owner")?,
            lock: lock.identity()?,
            observed: ipc::stamp()?,
            phase: Phase::Starting,
            reached_ready: false,
            teardown_exit: None,
            compose_owed: false,
            children: BTreeMap::new(),
            processes: None,
            waiting: Vec::new(),
            error: None,
            replacing: None,
            withdrawal: None,
        })
    }

    pub(super) fn saved(root: &Path) -> Result<Option<Self>> {
        // A decoder error may quote an arbitrary field or enum value.
        catalog::optional(&root.join("owner.json"))
            .map_err(|_| anyhow::anyhow!("cannot read saved supervisor"))
    }

    pub(super) fn services(&self) -> Option<&[Service]> {
        self.processes.as_ref().map(|p| p.services.as_slice())
    }

    /// During withdrawal and drain the graph still holds the previous
    /// service's exit. Only mask that row, and only in the status response.
    pub(super) fn for_status(mut self) -> Self {
        if let Some(name) = &self.replacing
            && let Some(processes) = &mut self.processes
            && let Some(service) = processes.services.iter_mut().find(|s| s.name() == name)
        {
            service.restarting();
        }
        self
    }

    pub(super) fn failed_service(&self) -> Option<&Service> {
        let services = self.services()?;
        match self.phase {
            Phase::Degraded if self.error.is_none() => {
                services.iter().find(|service| service.failure().is_some())
            }
            // A final stop can have unrelated errors or other children
            // that exited during shutdown. Only use the recorded cause.
            Phase::Stopping | Phase::Failed if self.error.is_some() => services
                .iter()
                .find(|service| service.failure() == self.error),
            _ => None,
        }
    }

    pub(super) fn reason(&self) -> Option<String> {
        // A failed service can be replaced while siblings keep running.
        // Do not turn that transient problem into a failed explicit stop.
        self.error
            .clone()
            .or_else(|| self.failed_service()?.failure())
    }

    fn update_phase(&mut self, graph: &mut Supervisor, timed_out: bool) -> bool {
        let pending = graph.waiting();
        let failure = graph.failure(!self.reached_ready).or_else(|| {
            (!self.reached_ready && !pending.is_empty() && timed_out)
                .then(|| readiness_timeout(&pending))
        });
        // Stop on a startup failure or when the last service has exited.
        // A replacement can briefly leave the graph without live children.
        let finished = graph.finished();
        let phase = if (!self.reached_ready && failure.is_some())
            || (self.replacing.is_none() && finished.is_some())
        {
            self.error = failure.or_else(|| {
                finished
                    .filter(|code| *code != 0)
                    .map(|_| "A process exited without a recorded status".into())
            });
            graph.stop();
            Phase::Stopping
        } else if self.replacing.is_some() || failure.is_some() {
            Phase::Degraded
        } else if pending.is_empty() {
            self.reached_ready = true;
            Phase::Ready
        } else if self.reached_ready {
            Phase::Degraded
        } else {
            Phase::Starting
        };
        let changed = self.phase != phase;
        self.phase = phase;
        changed
    }

    // The control channel limits a response to 256 KiB. Keep service and
    // waiting lists bounded on display, without limiting the supervised graph
    // or dropping process identities needed during recovery.
    pub(super) fn displayable(&self) -> bool {
        const MAX_ROWS: usize = 256;
        self.services().is_none_or(|rows| rows.len() <= MAX_ROWS)
            && self.waiting.len() <= MAX_ROWS
            && self
                .waiting
                .iter()
                .all(|w| w.len() <= 128 && !w.contains(char::is_control))
            && self
                .error
                .as_ref()
                .is_none_or(|e| e.len() <= MAX_ERROR_BYTES)
    }

    pub fn load(root: &Path, run: Uuid) -> Result<Option<Self>> {
        Ok(Self::saved(root)?.filter(|record| record.run == run))
    }
    fn stop_dependencies(&mut self, account: &Account, id: Uuid) -> Result<()> {
        if self.compose_owed {
            data::compose::stop(account, id, self.run)?;
            self.compose_owed = false;
        }
        Ok(())
    }

    /// A reboot ends host processes, but cannot prove what a service stop
    /// did outside the process tree. Never turn the saved command into a
    /// new launch, or mistake a damaged manifest for permission to release.
    pub(super) fn previous_stop(&self, launch: &Launch) -> Result<Option<String>> {
        ensure!(
            self.owner
                .previous_boot(self.children.values().flat_map(|c| c.identities()))?,
            "cleanup_uncertain: inconsistent boot identities"
        );
        let pending = pending_stops(launch, self)?;
        if pending.is_empty() && !self.compose_owed {
            return Ok(None);
        }
        ensure!(
            launch.teardown.is_none() && (!self.compose_owed || launch.compose_digest.is_some()),
            "cleanup_uncertain: inconsistent Compose assignment"
        );
        let target = format!("parcela -w {}", launch.checkout.id);
        let mut advice = format!("Inspect {target} logs.");
        if !pending.is_empty() {
            let services = if pending.len() <= 32 {
                pending.join(", ")
            } else {
                format!(
                    "all {} services with unconfirmed stops in the saved run",
                    pending.len()
                )
            };
            advice.push_str(&format!(
                " Verify external cleanup for {services}. Parcela will not replay service stops."
            ));
        }
        if launch.compose_digest.is_some() {
            advice.push_str(" Parcela will verify and stop the assigned Compose containers.");
        }
        advice.push_str(&format!(
            " Then run {target} down --if-run {} --confirm-previous-stop",
            self.run
        ));
        Ok(Some(advice))
    }

    pub(super) fn confirm_previous_stop(&mut self, root: &Path) -> Result<()> {
        // Keep the actual child evidence, including any missing stop receipts.
        // The owner's decision is not proof that a stop command succeeded.
        self.phase = Phase::Stopped;
        self.compose_owed = false;
        self.processes = None;
        self.waiting.clear();
        self.error = None;
        self.save(root, None)
    }

    pub fn alive(&self, root: &Path) -> bool {
        self.owner.alive() && self.lock.locked(&root.join("owner.lock")).unwrap_or(false)
    }
    pub(super) fn recovery_blocked(&self) -> bool {
        matches!(self.phase, Phase::Uncertain | Phase::CleanupFailed)
            || (!self.phase.done() && self.owner.alive())
    }
    pub fn publishable(&self, root: &Path) -> bool {
        matches!(self.phase, Phase::Ready | Phase::Degraded)
            && ipc::fresh(self.observed)
            && self.alive(root)
            && matches!(stopping(root, self.run), Ok(false))
    }
    pub(super) fn save(&mut self, root: &Path, graph: Option<&Supervisor>) -> Result<()> {
        self.save_at(root, graph, ipc::stamp()?)
    }

    fn save_at(&mut self, root: &Path, graph: Option<&Supervisor>, observed: u64) -> Result<()> {
        if let Some(graph) = graph {
            self.children = graph.children();
            self.processes = Some(graph.process_list(!self.compose_owed));
            self.waiting = if self.phase.done() || self.phase == Phase::Stopping {
                Vec::new()
            } else {
                graph.waiting()
            };
        }
        self.observed = observed;
        private::write_json(&root.join("owner.json"), self)
    }
}

pub(super) fn stop_request(root: &Path) -> Result<Option<Uuid>> {
    catalog::optional(&root.join("stop.json"))
}

pub fn stopping(root: &Path, run: Uuid) -> Result<bool> {
    Ok(stop_request(root)? == Some(run))
}

pub(super) fn permit_start(root: &Path, run: Uuid, interrupted: bool) -> Result<()> {
    ensure!(!interrupted && !stopping(root, run)?, Cancelled);
    Ok(())
}

pub fn stop(root: &Path, run: Uuid) -> Result<()> {
    private::write_json(&root.join("stop.json"), &run)
}

/// Daemons inherit neither a caller's descriptors nor its shell environment.
/// The separate account supervisor constructs each project's launch context.
pub fn command(account: &Account, role: &str) -> Result<Command> {
    policy::require_installed_executable()?;
    let mut cmd = Command::new(policy::EXECUTABLE);
    cmd.arg(role)
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", account.home()?)
        .env("USER", &account.login)
        .env("LANG", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: both calls are async-signal-safe in the child before exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::umask(0o077);
            Ok(())
        });
    }
    Ok(cmd)
}

pub fn spawn(account: &Account, id: Uuid, run: Uuid, recover: bool) -> Result<Identity> {
    let mut cmd = command(account, "__owner")?;
    cmd.arg(id.to_string()).arg(run.to_string());
    if recover {
        cmd.arg("--recover");
    }
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let identity = Identity::read(pid);
    thread::spawn(move || {
        let _ = child.wait();
    });
    identity?.context("workspace owner exited before registration")
}

#[derive(Debug)]
struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("start cancelled")
    }
}

fn enrolled(account: &Account) -> Result<()> {
    let policy = Machine::load()?;
    let current = policy.account(account.uid)?;
    ensure!(current.id == account.id, "account_disabled");
    current.proof()?;
    Ok(())
}

pub fn run(workspace: Uuid, run: Uuid, recover: bool) -> Result<()> {
    policy::require_installed_executable()?;
    let account = ipc::account()?;
    let root = catalog::runtime(&account, workspace);
    private::existing_directory(&root)?;
    let lock = Lock::acquire(&root.join("owner.lock"))?;
    let item = Catalog::open(&account, false)?.get(workspace)?;
    let launch = Launch::read(&account, &item)?.context("no saved launch")?;
    ensure!(
        item.lease == Some(run) && launch.allocation.run == run,
        "run_changed"
    );
    ensure!(launch.boot == process::boot_id()?, "previous_boot");
    let previous = Report::load(&root, run)?;
    ensure!(
        recover == previous.is_some() && !previous.as_ref().is_some_and(|p| p.phase.done()),
        "invalid_owner_transition"
    );
    ensure!(
        !recover || item.activated_boot.as_ref() == Some(&launch.boot),
        "missing active launch"
    );
    let retry = previous
        .as_ref()
        .is_some_and(|r| r.phase == Phase::CleanupFailed);
    let mut report = Report::starting(run, &lock)?;
    if let Some(p) = previous {
        report.children = p.children;
        report.processes = p.processes;
        report.reached_ready = p.reached_ready;
        report.compose_owed = p.compose_owed;
        if !retry {
            report.error = p.error;
        }
        if matches!(
            p.phase,
            Phase::Stopping | Phase::Uncertain | Phase::CleanupFailed
        ) {
            report.phase = Phase::Stopping;
        }
    }
    report.save(&root, None)?;
    if !recover {
        // Publish evidence before granting even one command permission.
        // A lost preparation can later be released without guessing.
        Catalog::open(&account, true)?.activate(
            workspace,
            run,
            &launch.boot,
            launch.teardown.is_some(),
        )?;
    }
    let result = supervise(&account, &root, &launch, &mut report, recover, retry);
    if let Err(error) = result {
        // This also handles a missing checkout and an enrollment being
        // disabled mid-run. A signal requires a matching session identity.
        let rescue = native::rescue(&report.children);
        let uncertain = rescue.is_err();
        let hooks = stop_owed(&launch, &report);
        // A bad manifest, changed inputs or a different daemon must not
        // discard the dependencies needed by an unfinished custom stop.
        let cleanup = if hooks {
            rescue
        } else {
            rescue.and_then(|()| report.stop_dependencies(&account, workspace))
        };
        report.phase = if uncertain {
            Phase::Uncertain
        } else if cleanup.is_err() || hooks {
            Phase::CleanupFailed
        } else if error.is::<Cancelled>() {
            report.phase = Phase::Stopped;
            return report.save(&root, None);
        } else {
            Phase::Failed
        };
        report.error = Some(match cleanup {
            Ok(()) if report.compose_owed => format!(
                "{error:#}. Private Compose dependencies remain assigned for the unfinished stop"
            ),
            Ok(()) => format!("{error:#}"),
            Err(cleanup) => format!("{error:#}. Cleanup needs inspection. {cleanup:#}"),
        });
        report.save(&root, None)?;
    }
    Ok(())
}

fn stop_owed(launch: &Launch, report: &Report) -> bool {
    !pending_stops(launch, report).is_ok_and(|pending| pending.is_empty())
}

fn pending_stops<'a>(launch: &Launch, report: &'a Report) -> Result<Vec<&'a str>> {
    if launch.teardown.is_some() {
        // A service may also be called teardown. Its stop command has no
        // relationship to the one-shot hook.
        return Ok(Vec::new());
    }
    let manifest = Manifest::parse_native(&launch.document)
        .map_err(|_| anyhow::anyhow!("cleanup_uncertain: cannot read saved service stops"))?;
    Ok(report
        .children
        .iter()
        .filter_map(|(key, child)| {
            (!child.stopped
                && manifest
                    .processes
                    .get(key)
                    .is_some_and(|p| p.stop.is_some()))
            .then_some(key.as_str())
        })
        .collect())
}

pub(super) fn approved_commands(root: &Path, launch: &Launch) -> Result<(Manifest, Inputs)> {
    let (_, manifest) = launch
        .checkout
        .confirmed(Some(&policy::digest(launch.document.as_bytes())))?;
    let inputs = Inputs::resolve(root, &launch.checkout.source, None)?;
    inputs.check(&launch.inputs)?;
    Ok((manifest, inputs))
}

fn supervise(
    account: &Account,
    root: &Path,
    launch: &Launch,
    report: &mut Report,
    recover: bool,
    retry: bool,
) -> Result<()> {
    // A replacement owner may drain a recorded hook but must never
    // create a second one, even if the original died before registration.
    ensure!(
        !(recover && launch.teardown.is_some()),
        "teardown_interrupted: check the log and external effects before retiring"
    );
    let signals = Signals::new()?;
    let authorize = |run, allow_stop: bool| -> Result<()> {
        launch.verify_active(account)?;
        enrolled(account)?;
        if !allow_stop {
            // Setup, dependencies or a durable owner write can leave a new
            // command waiting. Recheck the input approval at its release.
            Inputs::resolve(root, &launch.checkout.source, None)?.check(&launch.inputs)?;
            permit_start(root, run, signals.received() != 0)?;
        }
        Ok(())
    };
    let checked_plan = || -> Result<_> {
        let (manifest, inputs) = approved_commands(root, launch)?;
        let workspace = launch.workspace();
        let project =
            data::compose::Project::read(&workspace, &manifest, &inputs.launch.environment)?;
        ensure!(
            project.as_ref().map(|p| &p.digest) == launch.compose_digest.as_ref(),
            "compose_changed: review the Compose file and start a new run"
        );
        Ok((manifest, workspace, inputs, project))
    };
    let (manifest, workspace, mut inputs, project) = checked_plan()?;
    launch.candidates(&mut inputs.launch)?;
    let make_graph = |setup, env: &native::Inputs| {
        launch.graph(
            project.as_ref().map_or(&manifest, |p| &p.host),
            root,
            env,
            setup,
        )
    };
    if !recover && stopping(root, report.run)? {
        report.phase = Phase::Stopped;
        return report.save(root, None);
    }
    // Reject unsupported services before creating inventory. Reserve all
    // ports before invoking Docker and verify dependencies before setup.
    if !recover {
        make_graph(false, &inputs.launch)?;
    }
    // A recovering stop hook may still need the exact running containers.
    // A container-only cleanup can proceed directly from its inventory.
    let host_pending =
        report.phase != Phase::Stopping || (report.compose_owed && stop_owed(launch, report));
    let mut dependencies = None;
    if let Some(project) = project.as_ref().filter(|_| host_pending) {
        let active = data::compose::Session::open(
            account,
            &workspace,
            &manifest,
            project,
            report.run,
            recover,
            || {
                authorize(report.run, recover)?;
                report.compose_owed = true;
                report.save(root, None)
            },
        )?;
        active.export(&mut inputs.launch.environment)?;
        dependencies = Some(active);
    }
    let start = if launch.teardown.is_some() {
        None
    } else if recover {
        Some(data::recover(account, &workspace, &manifest)?)
    } else {
        Some(data::begin(account, &workspace, &manifest, || {
            authorize(report.run, false)
        })?)
    };
    let setup = start.as_ref().is_some_and(data::Start::setup);
    if recover && setup && !report.children.contains_key("setup") {
        // A missing setup registration never authorizes replay. A proven
        // stop can still adopt recorded children and run their stop hooks.
        // Keep Pending for explicit resolution after this lease closes.
        ensure!(
            report.phase == Phase::Stopping || stopping(root, report.run)?,
            "setup_uncertain: inspect the saved data before retrying"
        );
        report.phase = Phase::Stopping;
    }
    let nodes = make_graph(setup, &inputs.launch)?;
    let mut graph = if launch.teardown.is_some() {
        // Preserve the preceding app logs and never create a missing data
        // directory on a cleanup path. This is a fresh, empty process graph.
        for dir in ["home", "tmp", "cache", "log", "log/processes"] {
            private::existing_directory(&root.join(dir))?;
        }
        Supervisor::adopt(nodes, root, &BTreeMap::new())
    } else if recover {
        Supervisor::adopt(nodes, root, &report.children)
    } else {
        Supervisor::new(nodes, root)?
    };
    if retry {
        graph.retry_failed_stops();
    }
    let mut replacement = None;
    let mut setup_pending = setup;
    // Only this fresh owner can prove it never permitted setup. An
    // interrupted owner's missing setup record is still uncertain.
    let mut setup_permitted = recover || !setup;
    let mut last = Instant::now();
    let mut waiting = Duration::ZERO;
    let limit = Duration::from_secs(manifest.readiness_timeout_seconds);
    let mut heartbeat = Instant::now();
    let mut check_account = Instant::now();
    loop {
        let now = Instant::now();
        if now >= check_account {
            enrolled(account)?;
            check_account = now + Duration::from_millis(500);
        }
        let cancelled = signals.received() != 0 || stopping(root, report.run)?;
        if cancelled || report.phase == Phase::Stopping {
            if cancelled
                && launch.teardown.is_some()
                && report.error.is_none()
                && report.teardown_exit.is_none()
            {
                // A hook can handle SIGTERM and exit zero after partial work.
                // A successful process exit cannot undo the cancellation.
                report.error =
                    Some("teardown_cancelled: inspect the log and external effects".into());
            }
            graph.stop();
            if report.phase != Phase::Stopping {
                report.phase = Phase::Stopping;
                report.save(root, Some(&graph))?;
            }
        }
        let mut observed = ipc::stamp()?;
        if report.phase != Phase::Stopping
            && let Some(session) = &mut dependencies
        {
            match session.tick(report.observed) {
                Ok(checked) => observed = checked,
                Err(error) => {
                    graph.stop();
                    report.phase = Phase::Stopping;
                    report.error = Some(format!("{error:#}"));
                    report.save(root, Some(&graph))?;
                }
            }
        }
        let mut setup_lock = None;
        let mut changed = match graph.tick(|state| {
            // Only a new custom stop can reach the gate while stopping.
            // Scripts may read project files even on the first down. Check
            // them after any blocking daemon inspection, including retries.
            if report.phase == Phase::Stopping {
                if report.compose_owed {
                    dependencies
                        .as_ref()
                        .context("missing Compose assignment for stop")?
                        .verify_stop()?;
                }
                checked_plan().context(
                    "restore the original project files and private inputs to run the stop command",
                )?;
            }
            report.save_at(root, Some(state), observed)?;
            // The command is still gated. Recheck after every blocking
            // verification and durable write before releasing the job.
            let releasing_setup = !setup_permitted && report.children.contains_key("setup");
            if let Some(review) = &launch.teardown {
                setup_lock = Some(data::authorize_teardown(
                    account, &workspace, &manifest, review,
                )?);
                approved_commands(root, launch)?;
            } else if releasing_setup {
                setup_lock = Some(
                    start
                        .as_ref()
                        .context("missing setup decision")?
                        .authorize_setup(&workspace, &manifest)?,
                );
            }
            authorize(report.run, report.phase == Phase::Stopping)?;
            if report.phase != Phase::Stopping && dependencies.is_some() {
                ensure!(
                    ipc::fresh(observed),
                    "Compose check expired before command release"
                );
            }
            setup_permitted |= releasing_setup;
            Ok(())
        }) {
            Ok(changed) => changed,
            Err(error) if report.phase != Phase::Stopping => {
                graph.stop();
                report.phase = Phase::Stopping;
                report.error = (!error.is::<Cancelled>()).then(|| format!("{error:#}"));
                true
            }
            Err(error) => return Err(error),
        };
        drop(setup_lock);
        if report.phase != Phase::Stopping && report.reached_ready && dependencies.is_none() {
            changed |= super::restart::Replacement::tick(
                &mut replacement,
                root,
                launch,
                report,
                &mut graph,
                limit,
                |run| authorize(run, false),
            )?;
        }
        if setup_pending
            && graph
                .children()
                .get("setup")
                .is_some_and(|c| c.exit == Some(0))
        {
            report.save_at(root, Some(&graph), observed)?;
            start
                .as_ref()
                .context("missing setup decision")?
                .setup_completed()?;
            setup_pending = false;
        }
        if report.phase == Phase::Stopping {
            if graph.finished().is_some() {
                if !setup_permitted {
                    data::resolve_setup(
                        account,
                        &workspace,
                        &manifest,
                        workspace.generation,
                        data::Resolution::Retry,
                    )?;
                }
                if let Some(failure) = graph.stop_failure() {
                    report.error = Some(if report.compose_owed {
                        format!(
                            "{failure}. Private Compose dependencies may still be running until the stop succeeds"
                        )
                    } else {
                        failure
                    });
                    report.phase = Phase::CleanupFailed;
                    return report.save(root, Some(&graph));
                }
                if report.compose_owed {
                    report.save(root, Some(&graph))?;
                    if let Err(error) = report.stop_dependencies(account, launch.checkout.id) {
                        report.error = Some(format!("compose_cleanup: {error:#}"));
                        report.phase = Phase::CleanupFailed;
                        return report.save(root, Some(&graph));
                    }
                }
                report.phase = if report.error.is_some() {
                    Phase::Failed
                } else {
                    Phase::Stopped
                };
                return report.save(root, Some(&graph));
            }
        } else {
            if !graph.hooks_running() {
                waiting += now.duration_since(last);
            }
            if launch.teardown.is_some() && graph.finished().is_some() {
                report.teardown_exit = graph
                    .children()
                    .get("teardown")
                    .and_then(|child| child.exit);
            }
            changed |= report.update_phase(&mut graph, waiting > limit);
        }
        if changed || now >= heartbeat {
            report.save_at(root, Some(&graph), observed)?;
            heartbeat = now + Duration::from_millis(350);
        }
        last = now;
        thread::sleep(Duration::from_millis(if report.phase == Phase::Ready {
            180
        } else {
            60
        }));
    }
}
