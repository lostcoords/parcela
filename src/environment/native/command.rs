//! One small, unprivileged session leader per command. Re-exec with an
//! empty environment. The owner holds a private socket to the leader and only
//! writes the job after durable registration. If it dies earlier, EOF
//! cannot authorize a job. The leader drains its children before exit.
use super::supervisor::{Child, Node};
use crate::process::{self, Identity};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    path::PathBuf,
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

const MAX_JOB: usize = 2 << 20;
const DRAIN: Duration = Duration::from_secs(5);

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Activity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::environment) command: Option<Registration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::environment) probe: Option<Guard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::environment) stop: Option<Guard>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(in crate::environment) stop_failed: bool,
    /// A completed worker passed its exec probe before exiting successfully.
    /// Never use this as a readiness proof for a running process.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(in crate::environment) completed_probe: bool,
    /// A terminal service result came from shutdown or replacement.
    /// Persist the outcome, never an Instant or a signal authorization.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(in crate::environment) intentional_exit: bool,
    /// The owner withdrew this listener and must never re-pin it on recovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::environment) lost_listener: Option<process::ListenerStamp>,
}

impl Activity {
    pub(in crate::environment) fn empty(&self) -> bool {
        self == &Self::default()
    }

    pub(in crate::environment) fn identities(&self) -> impl Iterator<Item = &Identity> {
        self.probe.iter().chain(&self.stop).map(|id| &id.identity)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::environment) struct Guard {
    pub identity: Identity,
    pub token: Registration,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(not(target_os = "macos"), serde(transparent))]
#[cfg_attr(target_os = "macos", serde(deny_unknown_fields))]
pub(in crate::environment) struct Registration {
    nonce: Uuid,
    #[cfg(target_os = "macos")]
    task: process::AuditToken,
}

fn name(token: Uuid) -> String {
    format!("parcela-command-{token}")
}

impl Guard {
    fn service(child: &Child) -> Option<Self> {
        Some(Self {
            identity: child.identity.clone()?,
            token: child.native.command.unwrap_or_default(),
        })
    }

    fn signal(&self, signal: i32) -> Result<bool> {
        ensure!(
            !self.token.nonce.is_nil(),
            "missing native command registration"
        );
        process::signal_session(
            &self.identity,
            &name(self.token.nonce),
            #[cfg(target_os = "macos")]
            self.token.task,
            signal,
        )
    }
}

/// A durable readiness stamp is useful only while the same registered
/// leader still owns the command. Check this on recovery and renewal.
pub(super) fn verify(child: &Child) -> Result<()> {
    let guard = Guard::service(child).context("missing registered service leader")?;
    ensure!(guard.signal(0)?, "registered service leader exited");
    Ok(())
}

/// Clean up only verified native sessions from a private record. Never
/// load the project, re-run a hook, or signal an unverified numeric PGID.
pub fn rescue(children: &mut BTreeMap<String, Child>) -> Result<()> {
    let mut pending = Vec::new();
    for child in children.values() {
        pending.extend(Guard::service(child));
        pending.extend(child.native.probe.iter().chain(&child.native.stop).cloned());
    }
    // A corrupt or stale registration cannot authorize a signal. Still
    // clean up the other verified commands before reporting the error.
    let mut failure = None;
    let start = Instant::now();
    let grace = Duration::from_secs(2);
    let mut signal = libc::SIGTERM;
    let mut forced = false;
    while !pending.is_empty() {
        pending.retain(|guard| match guard.signal(signal) {
            Ok(alive) => alive,
            Err(error) => {
                failure.get_or_insert(error);
                false
            }
        });
        if pending.is_empty() {
            break;
        }
        ensure!(
            start.elapsed() < grace + DRAIN,
            "native command cleanup incomplete"
        );
        std::thread::sleep(Duration::from_millis(20));
        signal = if !forced && start.elapsed() >= grace {
            forced = true;
            libc::SIGUSR1
        } else {
            0
        };
    }
    if let Some(error) = failure {
        return Err(error);
    }
    // A saved stop can be waiting at its command gate when approval
    // fails. After a verified drain there is no live job to adopt. Keep
    // the debt for an explicit retry, without replaying a successful stop.
    for child in children.values_mut() {
        if child.native.stop.take().is_some() {
            child.native.stop_failed = true;
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    script: String,
    env: BTreeMap<String, String>,
    directory: PathBuf,
}

/// Dropping an unopened gate closes stdin and denies permission.
pub(in crate::environment) struct Gate {
    socket: UnixStream,
    job: Vec<u8>,
    launch: Arc<super::Launch>,
}

impl Gate {
    pub fn release(mut self) -> Result<()> {
        // The durable registration callback can block after the leader
        // starts. Revalidate before sending it any command or private input.
        self.launch.workspace.verified()?;
        self.socket
            .write_all(&self.job)
            .context("authorize recorded command")
    }
}

pub(in crate::environment) struct Task {
    pub guard: Guard,
    child: Option<std::process::Child>,
}

impl Task {
    pub fn launch(node: &Node, script: &str, log: Option<std::fs::File>) -> Result<(Self, Gate)> {
        let token = Uuid::new_v4();
        let (mut socket, input) = UnixStream::pair()?;
        socket.set_read_timeout(Some(DRAIN))?;
        socket.set_write_timeout(Some(DRAIN))?;
        let mut command = process::reexec()?;
        command
            .arg0(name(token))
            .env_clear()
            .stdin(OwnedFd::from(input));
        #[cfg(not(test))]
        command.arg("__native-command");
        #[cfg(test)]
        command.args([
            "--exact",
            "environment::native::command::entry",
            "--nocapture",
        ]);
        if let Some(log) = log {
            command.stdout(log.try_clone()?).stderr(log);
        } else {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
        let launch = node.launch.as_ref().context("missing native launch")?;
        let directory = launch.configure(&mut command, &node.working_dir)?;
        let job = serde_json::to_vec(&Job {
            script: script.to_owned(),
            env: node.env.clone(),
            directory,
        })?;
        ensure!(
            job.len() <= MAX_JOB,
            "native command and environment too large"
        );
        let mut child = command.spawn().context("launch native session leader")?;
        drop(command);
        let mut register = || -> Result<Guard> {
            // Exec can close its error fd before /proc exposes a complete
            // cmdline. Wait for the reaper and its signal handlers, not a delay.
            let mut ready = [0];
            socket
                .read_exact(&mut ready)
                .context("native session did not initialize")?;
            ensure!(&ready == b"R", "invalid native session acknowledgement");
            let identity =
                Identity::read(child.id())?.context("session leader exited before registration")?;
            let token = Registration {
                nonce: token,
                #[cfg(target_os = "macos")]
                task: process::AuditToken::pin(identity.pid)?,
            };
            let guard = Guard { identity, token };
            ensure!(guard.signal(0)?, "session leader exited at registration");
            Ok(guard)
        };
        let guard = match register() {
            Ok(guard) => guard,
            Err(error) => {
                drop(socket);
                // No job has been sent. This is still our direct child.
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        Ok((
            Self {
                guard,
                child: Some(child),
            },
            Gate {
                socket,
                job,
                launch: launch.clone(),
            },
        ))
    }

    pub fn adopt(guard: Guard) -> Self {
        Self { guard, child: None }
    }

    pub fn poll(&mut self) -> Result<Option<Option<i32>>> {
        if let Some(child) = &mut self.child {
            if let Some(status) = child.try_wait()? {
                self.child = None;
                self.guard.signal(0)?;
                return Ok(Some(Some(process::exit_code(status))));
            }
            return Ok(None);
        }
        Ok((!self.guard.signal(0)?).then_some(None))
    }

    pub fn signal(&self, signal: i32) -> Result<()> {
        // Never SIGKILL the subreaper. Ask it to kill and reap its tree.
        let signal = if signal == libc::SIGKILL {
            libc::SIGUSR1
        } else {
            signal
        };
        self.guard.signal(signal)?;
        Ok(())
    }

    pub fn abort(&mut self) -> Result<()> {
        self.signal(libc::SIGKILL)?;
        let deadline = Instant::now() + DRAIN;
        while self.poll()?.is_none() {
            ensure!(Instant::now() < deadline, "native command did not drain");
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        if self.child.is_some() {
            let _ = self.abort();
        }
    }
}

/// Private re-exec entrypoint, reached before the CLI or account setup.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn run() -> ! {
    match supervise() {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("native command: {error:#}");
            std::process::exit(125)
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
#[test]
fn entry() {
    if std::env::args()
        .next()
        .is_some_and(|name| name.starts_with("parcela-command-"))
    {
        run();
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn supervise() -> Result<i32> {
    use signal_hook::iterator::Signals;
    use std::{os::fd::AsFd, process::Command};
    // SAFETY: process-local operations with scalar arguments only. The
    // isolated session was established before exec on both platforms.
    ensure!(
        unsafe {
            libc::getuid() != 0
                && libc::getuid() == libc::geteuid()
                && libc::getgid() == libc::getegid()
                && libc::getsid(0) == libc::getpid()
        },
        "native session requires an unprivileged isolated account"
    );
    #[cfg(target_os = "linux")]
    ensure!(
        unsafe {
            libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) == 1
                && libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) == 0
        },
        "native session requires an unprivileged isolated account"
    );
    let mut signals = Signals::new([libc::SIGTERM, libc::SIGUSR1, libc::SIGCHLD])?;
    let mut socket = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    socket.write_all(b"R")?;
    let mut body = Vec::new();
    socket.take(MAX_JOB as u64 + 1).read_to_end(&mut body)?;
    if body.is_empty() {
        return Ok(125);
    }
    ensure!(body.len() <= MAX_JOB, "oversized command");
    let job: Job = serde_json::from_slice(&body)?;
    ensure!(
        std::env::current_dir()? == job.directory,
        "service working directory changed during registration"
    );
    if signals.pending().any(|sig| sig != libc::SIGCHLD) {
        return Ok(125);
    }
    let child = Command::new("/bin/sh")
        .arg("-c")
        .arg(job.script)
        .env_clear()
        .envs(job.env)
        .stdin(Stdio::null())
        .spawn()?;
    let mut stopping = false;
    let mut events = signals.forever();
    let code = 'running: loop {
        match events.next().unwrap_or(libc::SIGUSR1) {
            libc::SIGTERM if !stopping => {
                stopping = true;
                // SAFETY: group zero is our own isolated session's group.
                unsafe { libc::kill(0, libc::SIGTERM) };
            }
            libc::SIGUSR1 => break 128 + libc::SIGKILL,
            libc::SIGCHLD => {
                while let Some((pid, status)) = reap()? {
                    if pid == child.id() {
                        break 'running process::exit_code(status);
                    }
                }
            }
            _ => {}
        }
    };
    drain()?;
    Ok(code)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn reap() -> std::io::Result<Option<(u32, std::process::ExitStatus)>> {
    use std::os::unix::process::ExitStatusExt;
    let mut status = 0;
    // SAFETY: waitpid initializes status on a positive result. This
    // session leader is the only waiter for its children.
    loop {
        #[cfg(target_os = "linux")]
        let options = libc::WNOHANG | libc::__WALL;
        #[cfg(target_os = "macos")]
        let options = libc::WNOHANG;
        let pid = unsafe { libc::waitpid(-1, &mut status, options) };
        if pid >= 0 {
            return Ok(
                (pid > 0).then_some((pid as u32, std::process::ExitStatus::from_raw(status)))
            );
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Even a detached or double-forked descendant becomes our direct child
/// when its parent exits. Kill direct children in waves, keeping each PID
/// pinned until the next waitpid. Empty snapshots alone cannot prove exit.
#[cfg(target_os = "linux")]
fn drain() -> Result<()> {
    loop {
        loop {
            match reap() {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error) if error.raw_os_error() == Some(libc::ECHILD) => return Ok(()),
                Err(error) => return Err(error.into()),
            }
        }
        for task in std::fs::read_dir("/proc/self/task")? {
            let ids = std::fs::read_to_string(task?.path().join("children"))?;
            for id in ids.split_ascii_whitespace() {
                let pid = id.parse::<i32>()?;
                ensure!(pid > 1, "invalid direct child PID");
                // SAFETY: the kernel reported our own direct child. Its PID
                // cannot be reused until our next waitpid call.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Darwin reparents orphans to launchd. The leader stays live while
/// draining all groups in its private session, so its SID cannot be reused.
#[cfg(target_os = "macos")]
fn drain() -> Result<()> {
    loop {
        let reaped = loop {
            match reap() {
                Ok(Some(_)) => {}
                Ok(None) => break false,
                Err(e) if e.raw_os_error() == Some(libc::ECHILD) => break true,
                Err(e) => return Err(e.into()),
            }
        };
        if process::drain_session()? && reaped {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
