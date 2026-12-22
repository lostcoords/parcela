//! Process identity, ownership and signals: birth identities that survive PID reuse, process
//! groups, native TCP admission for the user service and signal handling.
#[cfg(target_os = "macos")]
mod darwin;
mod verified;
use anyhow::{Context, Result, ensure};
use signal_hook::{
    consts::{SIGHUP, SIGINT, SIGTERM},
    flag,
};
use std::{
    os::unix::process::{CommandExt, ExitStatusExt},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
pub(crate) use verified::{Accepted, ScanBatch};
pub use verified::{ListenerStamp, VerifiedListener};
#[cfg(target_os = "macos")]
pub(crate) use verified::{ListeningSocket, darwin_listeners};

/// Re-exec the exact CLI that prepared the launch snapshot. On Linux an
/// atomic upgrade can unlink the pathname while this process is running.
pub(crate) fn reexec() -> Result<Command> {
    #[cfg(target_os = "linux")]
    {
        Ok(Command::new("/proc/self/exe"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Command::new(std::env::current_exe()?))
    }
}

pub struct Signals {
    value: Arc<AtomicUsize>,
    registrations: Vec<signal_hook::SigId>,
}
impl Signals {
    pub fn new() -> Result<Self> {
        let value = Arc::new(AtomicUsize::new(0));
        let mut registrations = Vec::new();
        for signal in [SIGINT, SIGTERM, SIGHUP] {
            registrations.push(flag::register_usize(
                signal,
                value.clone(),
                signal as usize,
            )?);
        }
        Ok(Self {
            value,
            registrations,
        })
    }
    pub fn received(&self) -> usize {
        self.value.load(Ordering::Relaxed)
    }
}
impl Drop for Signals {
    fn drop(&mut self) {
        for id in &self.registrations {
            signal_hook::low_level::unregister(*id);
        }
    }
}

pub struct OwnedChild {
    child: Child,
    ended: bool,
}
impl OwnedChild {
    /// Starts `command` in its own process group with stdout and stderr in `log`.
    pub fn spawn_logged(command: &mut Command, log: std::fs::File) -> Result<Self> {
        command
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        Ok(Self {
            child: command
                .spawn()
                .with_context(|| format!("launch {}", command.get_program().to_string_lossy()))?,
            ended: false,
        })
    }
    /// Takes over a child spawned elsewhere; dropping it stops its process group.
    pub fn from_child(child: Child) -> Self {
        Self {
            child,
            ended: false,
        }
    }
    pub fn id(&self) -> u32 {
        self.child.id()
    }
    pub fn poll(&mut self) -> Result<Option<ExitStatus>> {
        let result = self.child.try_wait()?;
        self.ended |= result.is_some();
        Ok(result)
    }
    #[cfg(any(target_os = "macos", test))]
    /// SIGKILL to the whole group and reap at once, for a child nothing waits on.
    fn kill_now(mut self) {
        if !self.ended && self.poll().is_ok_and(|status| status.is_none()) {
            // SAFETY: the unreaped direct child still owns its PID/group identity.
            unsafe {
                libc::kill(-(self.child.id() as i32), libc::SIGKILL);
            }
            let _ = self.child.wait();
        }
        self.ended = true;
    }
    pub fn stop(&mut self, signal: i32) -> Result<ExitStatus> {
        if let Some(status) = self.poll()? {
            return Ok(status);
        }
        // SAFETY: the unreaped direct child still owns its PID/group identity.
        unsafe {
            libc::kill(-(self.child.id() as i32), signal);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.poll()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                // SAFETY: poll just confirmed that our unreaped child is alive.
                unsafe {
                    libc::kill(-(self.child.id() as i32), libc::SIGKILL);
                }
                let status = self.child.wait()?;
                self.ended = true;
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if !self.ended {
            let _ = self.stop(SIGTERM);
        }
    }
}
pub fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(SIGTERM))
}

/// Capture a bounded diagnostic command with a deadline and a retained child identity.
pub fn capture(
    command: &mut Command,
    timeout: Duration,
    limit: usize,
) -> Result<std::process::Output> {
    capture_with_input(command, timeout, limit, Stdio::null())
}

/// Hand a validated private file directly to a bounded child, without
/// revealing its contents in a command line or environment variable.
pub(crate) fn capture_with_input(
    command: &mut Command,
    timeout: Duration,
    limit: usize,
    input: Stdio,
) -> Result<std::process::Output> {
    let mut child = spawn_capture(command, input)?;
    read_capture(command, &mut child, Instant::now() + timeout, limit)
}

/// When the caller already holds a maintenance lock, even the usual five
/// seconds of SIGTERM grace must not extend a failed control operation.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn capture_until(
    command: &mut Command,
    deadline: Instant,
    limit: usize,
) -> Result<std::process::Output> {
    ensure!(Instant::now() < deadline, "command deadline expired");
    let mut child = spawn_capture(command, Stdio::null())?;
    let result = read_capture(command, &mut child, deadline, limit);
    if result.is_err() {
        child.kill_now();
    }
    let output = result?;
    ensure!(Instant::now() < deadline, "command deadline expired");
    Ok(output)
}

fn spawn_capture(command: &mut Command, input: Stdio) -> Result<OwnedChild> {
    command
        .process_group(0)
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(OwnedChild::from_child(
        command.spawn().context("launch backend control command")?,
    ))
}

fn read_capture(
    command: &Command,
    child: &mut OwnedChild,
    deadline: Instant,
    limit: usize,
) -> Result<std::process::Output> {
    use std::{io::Read, os::fd::AsRawFd};
    let program = std::path::Path::new(command.get_program())
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let mut stdout = child.child.stdout.take().context("missing stdout pipe")?;
    let mut stderr = child.child.stderr.take().context("missing stderr pipe")?;
    for fd in [stdout.as_raw_fd(), stderr.as_raw_fd()] {
        // SAFETY: both descriptors remain owned by their pipe handles through capture.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        ensure!(
            flags >= 0 && unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == 0,
            "cannot bound backend output reads"
        );
    }
    let mut events = [stdout.as_raw_fd(), stderr.as_raw_fd()].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut exited = None;
    let status = loop {
        for (event, (pipe, bytes)) in events.iter_mut().zip([
            (&mut stdout as &mut dyn Read, &mut out),
            (&mut stderr as &mut dyn Read, &mut err),
        ]) {
            if event.fd < 0 {
                continue;
            }
            let mut buffer = [0u8; 8192];
            loop {
                match pipe.read(&mut buffer) {
                    Ok(0) => {
                        // Poll ignores negative descriptors. A closed pipe
                        // would otherwise keep reporting POLLHUP.
                        event.fd = -1;
                        break;
                    }
                    Ok(count) => {
                        ensure!(bytes.len() + count <= limit, "backend response too large");
                        bytes.extend_from_slice(&buffer[..count]);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(error) => return Err(error.into()),
                }
            }
        }
        if let Some(status) = exited {
            break status;
        }
        exited = child.poll()?;
        if exited.is_some() {
            continue;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(
            !remaining.is_zero(),
            "{program} did not finish before the deadline"
        );
        // Large object reads can fill a pipe many times. Wait for the next
        // bytes, while checking child exit at least as often as before.
        let timeout = remaining.as_millis().clamp(1, 10) as libc::c_int;
        // SAFETY: the owned pipes and both entries live through this call.
        if unsafe { libc::poll(events.as_mut_ptr(), 2, timeout) } < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error.into());
            }
        }
    };
    Ok(std::process::Output {
        status,
        stdout: out,
        stderr: err,
    })
}
#[cfg(target_os = "linux")]
fn open_pidfd(pid: u32) -> Result<std::os::fd::OwnedFd> {
    use std::{
        io,
        os::fd::{FromRawFd, OwnedFd},
    };
    // SAFETY: pidfd_open takes a PID and zero flags, no pointers.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if raw < 0 {
        return Err(io::Error::last_os_error())
            .context("cannot pin supervisor process with pidfd_open");
    }
    // SAFETY: the kernel returned a new, owned close-on-exec descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(raw as i32) })
}

/// A native command runs as a dedicated session leader. Open the pidfd
/// before checking its durable registration, then deliver the signal on
/// that descriptor. A changed PID, boot, UID or token grants no authority.
#[cfg(target_os = "linux")]
pub(crate) fn signal_session(id: &Identity, token: &str, signal: i32) -> Result<bool> {
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    id.validated_boot()
        .context("invalid native command identity")?;
    if Identity::read(id.pid)?.as_ref() != Some(id) {
        ensure!(
            id.boot != boot_id()? || !group_active(id.pid)?,
            "session leader changed while its process group remains"
        );
        return Ok(false);
    }
    let signal_verified = |pidfd: &std::os::fd::OwnedFd| -> Result<()> {
        let p = format!("/proc/{}", id.pid);
        let cmd = std::fs::read(format!("{p}/cmdline"))?;
        // SAFETY: getsid and geteuid have no pointer arguments.
        ensure!(
            unsafe { libc::getsid(id.pid as i32) } == id.pid as i32
                && unsafe { libc::geteuid() != 0 && libc::geteuid() == libc::getuid() }
                && std::fs::metadata(&p)?.uid() == unsafe { libc::geteuid() }
                && cmd.split(|c| *c == 0).next() == Some(token.as_bytes())
                && Identity::read(id.pid)?.as_ref() == Some(id),
            "native session ownership changed"
        );
        // SAFETY: the pidfd pins this exact process. No siginfo supplied.
        if unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                pidfd.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        } < 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    };
    let result = open_pidfd(id.pid).and_then(|pidfd| {
        signal_verified(&pidfd).inspect_err(|_| {
            // During exit Linux can clear cmdline and change /proc ownership
            // before stat reports a zombie. Give the pinned leader one short
            // chance to finish. Never retry the signal or infer exit from a
            // timeout. Only the identity and group checks below prove cleanup.
            let mut event = libc::pollfd {
                fd: pidfd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: event is one writable pollfd for a live descriptor.
            unsafe { libc::poll(&raw mut event, 1, 25) };
        })
    });
    match result {
        Ok(()) => Ok(true),
        Err(_) if Identity::read(id.pid)?.as_ref() != Some(id) && !group_active(id.pid)? => {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "linux")]
fn group_active(pid: u32) -> Result<bool> {
    // SAFETY: signal zero only inspects the group. Zombie leaders can
    // leave a group visible until the new parent reaps them.
    if unsafe { libc::kill(-(pid as i32), 0) } < 0
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    {
        return Ok(false);
    }
    for entry in std::fs::read_dir("/proc")? {
        if let Some(member) = entry?
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
            && LinuxProcess::read(member)?.is_some_and(|proc| proc.group == pid)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(target_os = "macos")]
pub(crate) use darwin::{AuditToken, drain_session, launch_fds, signal_session};

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn signal_session(_: &Identity, _: &str, _: i32) -> Result<bool> {
    anyhow::bail!("native session control requires macOS or Linux")
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Identity {
    pub pid: u32,
    birth: u64,
    boot: String,
}
impl Identity {
    pub fn read(pid: u32) -> Result<Option<Self>> {
        let Some(birth) = birth(pid)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            pid,
            birth,
            boot: boot_id()?,
        }))
    }
    pub fn alive(&self) -> bool {
        Self::read(self.pid).is_ok_and(|current| current.as_ref() == Some(self))
    }
    /// Validate durable Linux process evidence before using it for signalling
    /// or concluding that a recorded guest no longer exists.
    #[cfg(target_os = "linux")]
    pub(crate) fn validated_boot(&self) -> Result<uuid::Uuid> {
        let boot = uuid::Uuid::parse_str(&self.boot)?;
        ensure!(
            self.pid > 1
                && self.pid <= i32::MAX as u32
                && self.birth > 0
                && self.boot.len() == 36
                && !boot.is_nil(),
            "invalid Linux process identity"
        );
        Ok(boot)
    }
    pub(crate) fn recorded_on(&self, boot: &str) -> bool {
        self.boot == boot
    }
    /// A changed lock needs positive boot evidence. A missing or corrupt ID cannot
    /// establish that even a single recorded process is gone.
    pub(crate) fn previous_boot<'a>(
        &'a self,
        others: impl Iterator<Item = &'a Self>,
    ) -> Result<bool> {
        let parse = |id: &str| -> Result<uuid::Uuid> {
            let boot = uuid::Uuid::parse_str(id)?;
            ensure!(id.len() == 36 && !boot.is_nil(), "invalid boot identity");
            Ok(boot)
        };
        let saved = parse(&self.boot)?;
        if saved == parse(&boot_id()?)? {
            return Ok(false);
        }
        for process in std::iter::once(self).chain(others) {
            if process.pid == 0 || process.birth == 0 || parse(&process.boot)? != saved {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
#[cfg(target_os = "linux")]
pub(crate) fn boot_id() -> Result<String> {
    Ok(std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned())
}
#[cfg(target_os = "linux")]
fn birth(pid: u32) -> Result<Option<u64>> {
    Ok(LinuxProcess::read(pid)?.map(|process| process.birth))
}

#[cfg(target_os = "linux")]
#[derive(Debug, Eq, PartialEq)]
struct LinuxProcess {
    parent: u32,
    group: u32,
    birth: u64,
}

#[cfg(target_os = "linux")]
impl LinuxProcess {
    fn read(pid: u32) -> Result<Option<Self>> {
        let bytes = match std::fs::read(format!("/proc/{pid}/stat")) {
            Ok(bytes) => bytes,
            // A process can exit between opening its stat file and reading it.
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ESRCH) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        Self::parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> Result<Option<Self>> {
        // comm can contain spaces, right parentheses, newlines and non-UTF8.
        let last = bytes
            .iter()
            .rposition(|b| *b == b')')
            .context("invalid process stat")?;
        let mut fields = std::str::from_utf8(&bytes[last + 1..])?.split_ascii_whitespace();
        if matches!(
            fields.next().context("missing process state")?,
            "Z" | "X" | "x"
        ) {
            return Ok(None);
        }
        let parent = fields.next().context("missing process parent")?.parse()?;
        let group = fields.next().context("missing process group")?.parse()?;
        // Field 22 (starttime), after consuming fields 3 through 5.
        let birth = fields.nth(16).context("missing process birth")?.parse()?;
        Ok(Some(Self {
            parent,
            group,
            birth,
        }))
    }
}
#[cfg(target_os = "macos")]
pub(crate) fn boot_id() -> Result<String> {
    // A running process cannot outlive its boot. Never cache failures or
    // the mutable PID, birth and audit-token evidence paired with this ID.
    static BOOT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(boot) = BOOT.get() {
        return Ok(boot.clone());
    }
    let mut bytes = [0u8; 128];
    let mut size = bytes.len();
    // SAFETY: the name and fixed output buffer remain owned through sysctlbyname.
    let result = unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            bytes.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    ensure!(
        result == 0 && size <= bytes.len(),
        "cannot identify host boot"
    );
    let boot = std::str::from_utf8(&bytes[..size])?.trim_end_matches('\0');
    ensure!(!uuid::Uuid::parse_str(boot)?.is_nil(), "invalid boot ID");
    Ok(BOOT.get_or_init(|| boot.to_owned()).clone())
}
#[cfg(target_os = "macos")]
fn birth(pid: u32) -> Result<Option<u64>> {
    Ok(darwin::Process::read(pid)?.map(|p| p.birth))
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn boot_id() -> Result<String> {
    anyhow::bail!("process identity requires macOS or Linux")
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn birth(_: u32) -> Result<Option<u64>> {
    anyhow::bail!("process identity requires macOS or Linux")
}

/// Every live process descending from a live root, the roots included. A pid can exit and be
/// reused between listing it and reading its identity, so each identity read is confirmed by a
/// second listing that still shows it under a parent in the tree.
pub fn tree(roots: &[Identity]) -> Result<Vec<Identity>> {
    let live_roots = || -> Result<std::collections::BTreeSet<u32>> {
        let mut pids = std::collections::BTreeSet::new();
        for root in roots {
            if Identity::read(root.pid)?.as_ref() == Some(root) {
                pids.insert(root.pid);
            }
        }
        Ok(pids)
    };
    let root_pids = live_roots()?;
    if root_pids.is_empty() {
        return Ok(Vec::new());
    }
    let pids = descendants(&parents(&root_pids)?, &root_pids);
    let identities: Vec<Identity> = pids
        .iter()
        .filter_map(|pid| Identity::read(*pid).transpose())
        .collect::<Result<_>>()?;
    let confirmed = parents(&root_pids)?;
    // A reused root PID must never authorize descendants of its successor.
    let members = descendants(&confirmed, &live_roots()?);
    Ok(identities
        .into_iter()
        .filter(|identity| members.contains(&identity.pid) && identity.alive())
        .collect())
}

/// Snapshot the same kernel parent records used for birth checks. Walking
/// task/*/children alone can miss surviving siblings when a child exits.
#[cfg(target_os = "linux")]
fn parents(_: &std::collections::BTreeSet<u32>) -> Result<Vec<(u32, u32)>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut parents = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let name = entry?.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        ensure!(
            Instant::now() < deadline,
            "timed out inspecting supervised process tree"
        );
        if let Some(process) = LinuxProcess::read(pid)? {
            parents.push((pid, process.parent));
        }
    }
    Ok(parents)
}

#[cfg(target_os = "macos")]
use darwin::parents;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn parents(_: &std::collections::BTreeSet<u32>) -> Result<Vec<(u32, u32)>> {
    let output = capture(
        Command::new("ps").args(["-A", "-o", "pid=,ppid="]),
        Duration::from_secs(5),
        1_000_000,
    )?;
    ensure!(
        output.status.success(),
        "cannot inspect supervised process tree"
    );
    Ok(String::from_utf8(output.stdout)?
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
        })
        .collect())
}

/// `roots` and every pid descending from one of them in `pairs`.
fn descendants(
    pairs: &[(u32, u32)],
    roots: &std::collections::BTreeSet<u32>,
) -> std::collections::BTreeSet<u32> {
    let mut pids = roots.clone();
    loop {
        let before = pids.len();
        for (pid, parent) in pairs {
            if pids.contains(parent) {
                pids.insert(*pid);
            }
        }
        if pids.len() == before {
            return pids;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_until_bounds_both_pipes_and_reaps_without_a_grace_period() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let run = |script: &str, deadline| {
            capture_until(
                Command::new("/bin/sh")
                    .current_dir(dir.path())
                    .env_clear()
                    .args(["-c", script]),
                deadline,
                4,
            )
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = run("printf test; printf fail >&2; exit 113", deadline)?;
        assert_eq!(result.status.code(), Some(113));
        assert_eq!(result.stdout, b"test");
        assert_eq!(result.stderr, b"fail");
        for command in ["printf extra; exit 113", "printf extra >&2; exit 113"] {
            assert!(
                run(command, deadline)
                    .unwrap_err()
                    .to_string()
                    .contains("too large")
            );
        }
        assert!(run(": > started", Instant::now()).is_err());
        assert!(!dir.path().join("started").exists());

        let start = Instant::now();
        let error = run(
            "trap '' TERM; exec /bin/sleep 10",
            start + Duration::from_millis(100),
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("did not finish before the deadline")
        );
        assert!(start.elapsed() < Duration::from_secs(3));
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_identity_ignores_parentheses_and_raw_bytes_in_process_names() {
        let stat = std::fs::read("/proc/self/stat").unwrap();
        let end = stat.iter().rposition(|b| *b == b')').unwrap();
        let mut renamed = b"123 (a)\xff\n)".to_vec();
        renamed.extend_from_slice(&stat[end + 1..]);
        let process = LinuxProcess::parse(&renamed).unwrap().unwrap();
        assert_eq!(process, LinuxProcess::parse(&stat).unwrap().unwrap());
        // SAFETY: getpgrp takes no parameters.
        assert_eq!(process.group, unsafe { libc::getpgrp() } as u32);
        assert!(LinuxProcess::parse(b"123 (test) S 1 2").is_err());
        assert!(LinuxProcess::parse(b"123 (test) Z 1 2").unwrap().is_none());
    }
}
