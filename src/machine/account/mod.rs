//! The account agent owns the registration index, protected control socket,
//! local dashboard and data path. It never launches a project on an HTTP
//! observation or on seeing a stopped registration.
pub(super) mod catalog;
pub(super) mod dashboard;
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub(super) use dashboard::remote::pair;
mod health;
mod inputs;
pub(super) use health::diagnose;
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub(super) use health::private_dashboard;
mod link;
mod operation;
pub mod owner;
mod restart;
mod routes;
mod scans;
mod settings;
mod tools;
use settings::Settings;
pub use tools::TerminalTools;
mod sharing;
#[cfg(test)]
mod status_contract;

use super::{
    edge::protocol::{Action, Applied, Audience},
    ipc,
    policy::{self, Account, Machine},
};
use crate::{
    environment::native,
    process::{self, Signals},
    state::private::{self, Lock},
};
use anyhow::{Context, Result, ensure};
use catalog::{Catalog, Item, Launch};
use link::Link;
pub use operation::Target;
use owner::{Phase, Report};
use routes::{Observation, Routes};
use scans::Scans;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sharing::Withdrawal;
use std::{
    io,
    sync::{
        Arc, RwLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::{UnixListener, UnixStream},
    sync::Semaphore,
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval, sleep, timeout},
};
use uuid::Uuid;

const PULSE_INTERVAL: Duration = Duration::from_millis(400);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Command {
    Up(Target, Option<TerminalTools>),
    Share(Target, Uuid, String, Audience),
    Unshare(Target, Option<Uuid>),
    // Older agents must reject an exact withdrawal, never interpret it as
    // their existing request to end all grants on the run.
    UnshareGrant {
        target: Target,
        run: Uuid,
        grant: Uuid,
    },
    Down(Target, Option<Uuid>),
    ConfirmPreviousStop(Target, Uuid),
    Status(Option<Target>, bool),
    Logs(Target, Option<String>, usize),
    Ui,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    Pair,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    Devices(Option<String>),
    Check(Uuid),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    protocol: u32,
    enrollment: Uuid,
    command: Command,
}

pub struct Agent {
    account: Account,
    edge_uid: u32,
    issuer_uid: u32,
    port: u16,
    lan_port: u16,
    installation: Uuid,
    link: Link,
    stream_limit: AtomicUsize,
    routes: RwLock<Routes>,
    status_reads: tokio::sync::Mutex<Scans>,
    settings_read: Arc<tokio::sync::Mutex<()>>,
    publications: tokio::sync::Mutex<()>,
    standing: Arc<tokio::sync::Mutex<()>>,
    dashboard_handle: Uuid,
    browser: dashboard::Browser,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    remote: RwLock<std::sync::Weak<dashboard::remote::Access>>,
}

impl Agent {
    fn new(account: Account, policy: Machine) -> Self {
        Self {
            link: Link::new(&account, policy.id),
            stream_limit: AtomicUsize::new(account.streams),
            edge_uid: policy.edge_uid,
            issuer_uid: policy.issuer_uid,
            account,
            installation: policy.id,
            port: policy.local.public(),
            lan_port: policy.local.port,
            routes: RwLock::default(),
            status_reads: tokio::sync::Mutex::default(),
            settings_read: Arc::default(),
            publications: tokio::sync::Mutex::default(),
            standing: Arc::default(),
            dashboard_handle: Uuid::new_v4(),
            browser: dashboard::Browser::default(),
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            remote: RwLock::default(),
        }
    }
    fn enrolled(&self) -> Result<(Machine, String)> {
        policy::require_installed_executable()?;
        let policy = Machine::load()?;
        ensure!(
            policy.id == self.installation
                && policy.local.public() == self.port
                && policy.local.port == self.lan_port
                && policy.edge_uid == self.edge_uid
                && policy.issuer_uid == self.issuer_uid,
            "installation_changed"
        );
        let account = policy.account(self.account.uid)?;
        ensure!(
            account.id == self.account.id && account.headless == self.account.headless,
            "account_changed"
        );
        let proof = account.proof()?;
        Ok((policy, proof))
    }

    fn observe(&self, item: &Item) -> Result<Option<Observation>> {
        let account = &self.account;
        let root = catalog::runtime(account, item.checkout.id);
        let run = item.lease.context("missing lease")?;
        let Some(report) = Report::load(&root, run)? else {
            return Ok(None);
        };
        if !report.publishable(&root) {
            return Ok(None);
        }
        let launch = Launch::read(account, item)?.context("missing launch")?;
        ensure!(
            launch.allocation.run == run && launch.boot == process::boot_id()?,
            "run_changed"
        );
        // Withdraw this run if its registered checkout loses its identity.
        // Status and generation-checked stop still use the private run record.
        launch.checkout.validate()?;
        let mut endpoints = launch.services();
        // While a replacement is pending, retain independent service
        // bindings, but never publish the old or unready replacement.
        if report.phase == Phase::Degraded {
            endpoints.retain(|e| {
                report.replacing.as_ref() != Some(&e.service)
                    && report
                        .children
                        .get(&e.service)
                        .is_some_and(|c| c.listener.is_some())
            });
        }
        let generation = u64::try_from(launch.allocation.generation)?;
        let previous = self
            .routes
            .read()
            .expect("routes")
            .candidates(&root, &report, generation);
        let services = native::renew_listeners(
            &report.children,
            &endpoints,
            &launch.allocation.ports,
            previous,
        )?;
        // Preserve the name-to-listener association in this account. The
        // edge needs only the binding it issued, never the service label.
        let services = services
            .into_iter()
            .map(|(service, listener)| {
                let (name, _) = launch
                    .allocation
                    .endpoints
                    .get(&service)
                    .context("unknown_binding")?;
                Ok((service, (name.binding, listener)))
            })
            .collect::<Result<_>>()?;
        if !report.publishable(&root) {
            return Ok(None);
        }
        Ok(Some(Observation {
            root,
            report,
            generation,
            services,
        }))
    }

    /// Only reconcile after an explicit launch intent was recorded. A lost
    /// prepare reply can be released, never converted to a fresh start.
    async fn reconcile(&self, observed: Item, online: bool) -> Result<()> {
        let id = observed.checkout.id;
        let run = observed.lease.context("invalid lease")?;
        let root = catalog::runtime(&self.account, id);
        // An idle scan must not take the operator's lock on every pulse.
        // A stale observation can only defer work until the next pulse.
        // After a reboot the saved process and stop evidence still matters.
        if let Some(boot) = observed.activated_boot
            && boot == process::boot_id()?
            && let Some(report) = Report::load(&root, run)?
            && report.recovery_blocked()
        {
            return Ok(());
        }
        let Some(_op) = Lock::try_acquire(&root.join("operation.lock"))? else {
            return Ok(());
        };
        let Some(pin) = Lock::try_acquire(&root.join("owner.lock"))? else {
            return Ok(());
        };
        let item = Catalog::open(&self.account, false)?.get(id)?;
        if item.lease != Some(run) {
            return Ok(());
        }
        if let Some(boot) = &item.activated_boot {
            let evidence = operation::Evidence::read(&self.account, &item)?;
            if evidence.previous_stop.is_some() {
                return Ok(());
            }
            let mut report = evidence.report.context("missing supervisor evidence")?;
            if boot != &process::boot_id()? {
                // The hook cannot be retried. Its processes are gone, but
                // reboot cannot prove how much of its work took effect.
                // Save that distinction *before* releasing the last lease.
                if item.retiring && !report.phase.done() {
                    report.phase = Phase::Failed;
                    report.teardown_exit = None;
                    report.error = Some(
                        "teardown_interrupted: check the log and external effects after restart"
                            .into(),
                    );
                    report.save(&root, None)?;
                }
            } else if !report.phase.done() {
                if report.recovery_blocked() {
                    return Ok(());
                }
                drop(pin);
                return self.spawn_owner(id, run, true).await;
            } else {
                for process in report.children.values().flat_map(|c| c.identities()) {
                    ensure!(
                        process::Identity::read(process.pid)?.as_ref() != Some(process),
                        "cleanup_pending"
                    );
                }
            }
        }
        // An offline edge retains the reservation. Still recover a lost
        // supervisor and act on a local stop while waiting to reconnect.
        if online {
            self.link.finish(run).await?;
            Catalog::open(&self.account, true)?.release(id, run)?;
        }
        Ok(())
    }

    fn refresh_policy(&self) -> Result<()> {
        let (policy, _) = self.enrolled()?;
        self.stream_limit
            .store(policy.account(self.account.uid)?.streams, Ordering::Relaxed);
        Ok(())
    }

    async fn pulse(
        self: &Arc<Self>,
        scans: &mut Scans,
        recovery: &mut scans::Recovery,
    ) -> Result<()> {
        let mut retried = false;
        let (reply, withdrawals, unresolved, order) = loop {
            let (observations, unresolved) = scans.observations(self).await?;
            // Apply a Pulse and its share snapshot in order with explicit
            // share changes. Never let an old reply resurrect a grant.
            let order = self.publications.lock().await;
            let (runs, withdrawals) = self.routes.write().expect("routes").refresh(observations);
            let reply = self
                .link
                .request(Action::Pulse {
                    dashboard: Some(self.dashboard_handle),
                    runs,
                })
                .await;
            // A compatible policy update rejects the old revision before
            // applying this pulse. Recheck enrollment and every listener
            // once before clearing a healthy dashboard. Never retry a
            // project command, write, or a pulse with an ambiguous outcome.
            if !retried
                && reply
                    .as_ref()
                    .is_err_and(|e| e.to_string() == "policy_changed")
            {
                self.refresh_policy()?;
                retried = true;
                continue;
            }
            break (reply, withdrawals, unresolved, order);
        };
        let now = ipc::stamp()?;
        let applied = match reply {
            Ok(Applied::Pulse {
                dashboard,
                states,
                shares,
                draining,
            }) => {
                self.routes
                    .write()
                    .expect("routes")
                    .applied(now, dashboard, states, shares);
                // A different run can still be draining. Acknowledge only
                // after every stream of this omitted process has finished.
                for (run, path, id) in withdrawals {
                    if !draining.contains(&run) && catalog::optional::<Uuid>(&path)? != Some(id) {
                        private::write_json(&path, &id)?;
                    }
                }
                Ok(())
            }
            Ok(_) => Err(anyhow::anyhow!("invalid_edge_reply")),
            Err(error) => Err(error),
        };
        drop(order);
        recovery.schedule(self, unresolved, applied.is_ok());
        applied
    }

    async fn monitor(self: Arc<Self>) -> Result<()> {
        let mut scans = Scans::default();
        let mut recovery = scans::Recovery::default();
        let mut ticks = interval(PULSE_INTERVAL);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let signals = Signals::new()?;
        #[cfg(target_os = "linux")]
        let mut notify = self.account.headless;
        loop {
            ticks.tick().await;
            if signals.received() != 0 {
                return Ok(());
            }
            self.refresh_policy()?;
            match self.pulse(&mut scans, &mut recovery).await {
                Err(e) => self.routes.write().expect("routes").lost(&e.to_string()),
                #[cfg(target_os = "linux")]
                // The first successful heartbeat can still be waiting
                // for the issuer. Do not report a dashboard that serves 503.
                Ok(()) if notify && self.routes.read().expect("routes").dashboard.is_some() => {
                    notify_ready()?;
                    notify = false;
                }
                Ok(()) => {}
            }
            self.share_on_start();
        }
    }

    async fn command(
        &self,
        cmd: Command,
        stream: &mut tokio::net::unix::ReadHalf<'_>,
    ) -> Result<Value> {
        self.enrolled()?;
        // The caller sends exactly one frame. EOF is cancellation of the
        // passive wait, never cancellation of an already recorded launch.
        let observe_until_ready = |id, run| async move {
            use tokio::io::AsyncReadExt;
            tokio::select! {
                result=self.wait(id,run)=>result,
                _=stream.read_u8()=>anyhow::bail!("caller_disconnected"),
            }
        };
        match cmd {
            Command::Share(target, run, service, audience) => {
                self.share(&target, run, &service, audience, None).await
            }
            Command::Unshare(target, expected) => {
                self.unshare(&target, Withdrawal::Run(expected), None).await
            }
            Command::UnshareGrant { target, run, grant } => {
                self.unshare(&target, Withdrawal::Grant { run, id: grant }, None)
                    .await
            }
            Command::Up(target, tools) => {
                let started = self
                    .start(&target, operation::LaunchFrom::Terminal(tools))
                    .await?;
                let mut status = observe_until_ready(started.id, started.run).await?;
                if let Some(warning) = started.warning {
                    status["warning"] = Value::String(warning.into());
                }
                Ok(status)
            }
            Command::Down(target, expected) => self.down(&target, expected, None).await,
            Command::ConfirmPreviousStop(target, run) => {
                self.confirm_previous_stop(&target, run).await
            }
            Command::Status(target, wait) => {
                if let Some(target) = target {
                    let item = target.get(&Catalog::open(&self.account, false)?)?;
                    if wait {
                        observe_until_ready(
                            item.checkout.id,
                            item.lease.context("no active run to wait for")?,
                        )
                        .await
                    } else {
                        self.view(&item).await
                    }
                } else {
                    ensure!(!wait, "select one workspace to wait for");
                    self.list().await
                }
            }
            Command::Logs(target, name, lines) => {
                let item = target.get(&Catalog::open(&self.account, false)?)?;
                operation::tail(&self.account, item.checkout.id, name.as_deref(), lines)
            }
            Command::Ui => self.launch_dashboard().await,
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            Command::Pair => anyhow::bail!("requires_owner_terminal"),
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            Command::Devices(node) => self.devices(node).await,
            Command::Check(nonce) => self.check(nonce),
        }
    }

    async fn list(&self) -> Result<Value> {
        let items = Catalog::open(&self.account, false)?.all(false)?;
        Ok(Value::Array(self.views(&items).await?))
    }

    async fn commands(self: Arc<Self>, listener: UnixListener) -> Result<()> {
        let capacity = Arc::new(Semaphore::new(64));
        let waiters = Arc::new(Semaphore::new(32));
        let mut jobs = JoinSet::new();
        loop {
            while jobs.try_join_next().is_some() {}
            let (mut stream, _) = listener.accept().await?;
            if ipc::check(&stream, self.account.uid).is_err() {
                continue;
            }
            let Ok(permit) = capacity.clone().try_acquire_owned() else {
                continue;
            };
            let agent = self.clone();
            let waiters = waiters.clone();
            jobs.spawn(async move {
                let _permit = permit;
                let Ok(Ok(req)) =
                    timeout(Duration::from_secs(3), ipc::read::<Request>(&mut stream)).await
                else {
                    return;
                };
                #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
                if matches!(req.command, Command::Pair) && req.protocol == ipc::VERSION && req.enrollment == agent.account.id {
                    let _ = agent.pair_device(stream).await;
                    return;
                }
                let waiting = matches!(
                    req.command,
                    Command::Up(..) | Command::Status(_, true) | Command::Ui
                );
                let _slot = waiting.then(|| waiters.try_acquire_owned());
                let response = if req.protocol != ipc::VERSION || req.enrollment != agent.account.id
                {
                    Err("incompatible_agent: reinstall or restart the user service".to_owned())
                } else if matches!(_slot, Some(Err(_))) {
                    Err("too_many_waiters: retry shortly".to_string())
                } else {
                    let (mut reader, mut writer) = stream.split();
                    let operation = agent.command(req.command, &mut reader);
                    tokio::pin!(operation);
                    // A long setup may be perfectly healthy. The client must
                    // still distinguish it from a suspended or dead agent.
                    loop {
                        tokio::select! {
                            result = &mut operation => break result.map_err(|e|format!("{e:#}")),
                            _=sleep(Duration::from_secs(1)) => {
                                if !matches!(timeout(Duration::from_secs(1),ipc::send(&mut writer,&())).await, Ok(Ok(()))) {
                                    // Deliver a committed mutation even after its reader
                                    // has gone. Passive waits observe EOF themselves.
                                    let _=operation.await;
                                    return;
                                }
                            }
                        }
                    }
                };
                let _ = timeout(Duration::from_secs(3), ipc::respond(&mut stream, response)).await;
            });
        }
    }
}

/// PID 1 waits for the first published, authenticated dashboard route.
#[cfg(target_os = "linux")]
fn notify_ready() -> Result<()> {
    use std::os::{
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStrExt,
            net::{SocketAddr, UnixDatagram},
        },
    };
    let path = std::env::var_os("NOTIFY_SOCKET").context("missing systemd readiness socket")?;
    let address = match path.as_bytes().strip_prefix(b"@") {
        Some(name) => SocketAddr::from_abstract_name(name)?,
        None => SocketAddr::from_pathname(path)?,
    };
    UnixDatagram::unbound()?.send_to_addr(b"READY=1", &address)?;
    Ok(())
}

pub async fn run(boot: Option<Uuid>) -> Result<()> {
    policy::require_installed_executable()?;
    let account = ipc::account()?;
    ensure!(
        boot == account.headless.then_some(account.id),
        "agent_startup_mode_changed: check administrator policy"
    );
    #[cfg(target_os = "linux")]
    if account.headless {
        // Admission still requires the normal enrollment proof. This also
        // keeps a manual invocation from racing PID 1 for the account lock.
        let group = format!("0::/system.slice/{}", account.boot_service());
        // SAFETY: both calls only read process identity.
        ensure!(
            unsafe { libc::getppid() == 1 && libc::getegid() == account.gid }
                && std::fs::read_to_string("/proc/self/cgroup")?
                    .lines()
                    .any(|s| s == group),
            "headless_agent_requires_system_service"
        );
    }
    let path = account.state().join("agent.lock");
    let _lock = if account.headless {
        // The old on-demand agent may still be processing the mode change.
        // Wait for voluntary release. Never signal a PID or replace a lock.
        timeout(Duration::from_secs(5), async {
            loop {
                if let Some(lock) = Lock::try_acquire(&path)? {
                    return Ok::<_, anyhow::Error>(lock);
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .context("previous user service still owns the account")??
    } else {
        Lock::acquire(&path)?
    };
    let machine = Machine::load()?;
    let current = machine.account(account.uid)?;
    ensure!(
        current.id == account.id && current.headless == account.headless,
        "account_changed"
    );
    private::directory(&account.state().join("workspaces"))?;
    Catalog::open(&account, true)?;
    let ctl = ipc::bind(&account.runtime().join("cli.sock"), 0o600).await?;
    let data = ipc::bind(&account.runtime().join("data.sock"), 0o660).await?;
    let agent = Arc::new(Agent::new(account, machine));
    let remote = async {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        return agent.clone().private_loop().await;
        #[cfg(not(all(target_os = "linux", feature = "native-tailnet")))]
        std::future::pending::<Result<()>>().await
    };
    tokio::select! {
        result=remote=>result,
        result=agent.clone().commands(ctl)=>result,
        result=routes::serve(agent.clone(),data)=>result,
        result=agent.clone().monitor()=>result,
    }
}

async fn connect(account: &Account) -> Result<UnixStream> {
    let path = account.runtime().join("cli.sock");
    let mut started = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match timeout(Duration::from_secs(1), UnixStream::connect(&path)).await? {
            Ok(stream) => {
                ipc::check(&stream, account.uid)?;
                return Ok(stream);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) => {}
            Err(e) => return Err(e.into()),
        }
        ensure!(
            Instant::now() < deadline,
            "agent_unavailable: run parcela doctor"
        );
        if !started && !account.headless {
            let mut child = owner::command(account, "__agent")?.spawn()?;
            std::thread::spawn(move || child.wait());
            started = true;
        }
        sleep(Duration::from_millis(40)).await;
    }
}

pub async fn call(command: Command) -> Result<Value> {
    policy::require_installed_executable()?;
    let account = ipc::account()?;
    let mut cli = connect(&account).await?;
    request(&mut cli, &account, command).await
}

async fn request(cli: &mut UnixStream, account: &Account, command: Command) -> Result<Value> {
    let request = Request {
        protocol: ipc::VERSION,
        enrollment: account.id,
        command,
    };
    timeout(Duration::from_secs(2), ipc::send(cli, &request))
        .await
        .context("agent_send_timeout")??;
    loop {
        let response: Option<Result<Value, String>> =
            timeout(Duration::from_secs(4), ipc::read(cli))
                .await
                .context("agent_unresponsive: run parcela doctor, verify status before retrying")?
                .context("agent_disconnected: inspect parcela status")?;
        if let Some(answer) = response {
            return answer.map_err(anyhow::Error::msg);
        }
    }
}

/// Prepare a private input path before the first launch. Neither the
/// account agent nor project commands are required for this step.
pub(super) fn input_file(account: &Account, path: &std::path::Path) -> Result<std::path::PathBuf> {
    let id = register(account, path, None)?;
    Ok(inputs::path(&catalog::runtime(account, id)))
}

pub(super) fn create(
    account: &Account,
    path: &std::path::Path,
    args: super::checkout::Create,
) -> Result<Value> {
    // Check settings and reserved paths before the VCS creates anything.
    let home = Settings::load(account)?.data_home;
    let registered = Catalog::registrations(account)?
        .into_iter()
        .map(|i| i.checkout.source)
        .collect::<Vec<_>>();
    let created = super::checkout::create(path, args, &registered, home)?;
    created.sibling.register(account).with_context(|| {
        format!(
            "checkout retained at {}",
            created.sibling.checkout.source.display()
        )
    })?;
    Ok(created.report())
}

fn register(account: &Account, path: &std::path::Path, label: Option<&str>) -> Result<Uuid> {
    let settings = Settings::load(account)?;
    let item = Catalog::open(account, true)?.register_at(path, label, settings.data_home)?;
    private::directory(&catalog::runtime(account, item.checkout.id))?;
    Ok(item.checkout.id)
}

pub(super) fn reconnect(account: &Account, id: Uuid, path: &std::path::Path) -> Result<Value> {
    let item = Catalog::open(account, false)?.get(id)?;
    ensure!(
        item.lease.is_none(),
        "workspace_busy: run parcela -w {id} down first"
    );
    let _locks = operation::stopped_locks(account, id)?;
    let path = std::path::absolute(path)?;
    for part in path.ancestors() {
        ensure!(
            !part
                .symlink_metadata()
                .with_context(|| format!("inspect {part:?}"))?
                .is_symlink(),
            "checkout path was redirected. Use the physical path to the moved project"
        );
    }
    let source = path.canonicalize()?;
    let previous = &item.checkout.source;
    let checkout =
        Catalog::open(account, true)?.reconnect(&item, &source, |current, manifest| {
            super::data::reconnect(account, previous, &current.resource(), manifest)
        })?;
    Ok(serde_json::json!({
        "workspace":id, "state":"reconnected", "name":checkout.label, "path":checkout.source,
        "previous_path":previous, "vcs":checkout.vcs, "next":format!("parcela -w {id} status"),
    }))
}
