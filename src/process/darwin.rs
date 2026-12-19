//! Native process identity and scoped process snapshots. libproc reports
//! zero for both an empty list and an error. Only absence is a safe miss.
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeSet,
    io,
    time::{Duration, Instant},
};

pub(super) struct Process {
    pub parent: u32,
    pub group: u32,
    pub birth: u64,
    uid: u32,
    real: u32,
    saved: u32,
}

impl Process {
    pub fn read(pid: u32) -> Result<Option<Self>> {
        ensure!(pid > 0 && pid <= i32::MAX as u32, "invalid process ID");
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = size_of::<libc::proc_bsdinfo>();
        // SAFETY: PROC_PIDTBSDINFO initializes one proc_bsdinfo on success.
        let n = unsafe {
            libc::proc_pidinfo(
                pid as i32,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size as i32,
            )
        };
        if n == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                return Ok(None);
            }
            return Err(error).context("cannot inspect process identity");
        }
        ensure!(n as usize == size, "incomplete process birth identity");
        // SAFETY: proc_pidinfo reported the exact size of the requested record.
        let info = unsafe { info.assume_init() };
        ensure!(info.pbi_pid == pid, "unexpected process identity");
        if info.pbi_status == libc::SZOMB {
            return Ok(None);
        }
        let birth = info
            .pbi_start_tvsec
            .checked_mul(1_000_000)
            .and_then(|s| s.checked_add(info.pbi_start_tvusec))
            .filter(|t| *t > 0 && info.pbi_start_tvusec < 1_000_000)
            .context("invalid process birth identity")?;
        Ok(Some(Self {
            parent: info.pbi_ppid,
            group: info.pbi_pgid,
            birth,
            uid: info.pbi_uid,
            real: info.pbi_ruid,
            saved: info.pbi_svuid,
        }))
    }

    pub fn same_user(&self) -> bool {
        // SAFETY: these calls take no arguments.
        let uid = unsafe { libc::geteuid() };
        uid == self.uid && uid == self.real && uid == self.saved && uid == unsafe { libc::getuid() }
    }
}

// Never accept a full buffer. Both libproc list calls can truncate silently.
fn list<T: Copy>(
    initial: T,
    mut read: impl FnMut(*mut libc::c_void, i32) -> i32,
) -> io::Result<Vec<T>> {
    let mut output = vec![initial; 64];
    loop {
        let bytes = size_of_val(&output[..]);
        // SAFETY: __error points to the calling thread's errno.
        unsafe { *libc::__error() = 0 };
        let n = read(output.as_mut_ptr().cast(), bytes as i32);
        if n == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(0) {
                return Err(error);
            }
        }
        if n < 0 || n as usize > bytes || !(n as usize).is_multiple_of(size_of::<T>()) {
            return Err(io::Error::other("invalid macOS process list"));
        }
        if (n as usize) < bytes {
            output.truncate(n as usize / size_of::<T>());
            return Ok(output);
        }
        if output.len() >= 65_536 {
            return Err(io::Error::other("macOS process inspection limit reached"));
        }
        output.resize(output.len() * 2, initial);
    }
}

pub(super) fn descriptors(pid: u32) -> io::Result<Vec<libc::proc_fdinfo>> {
    let empty = libc::proc_fdinfo {
        proc_fd: 0,
        proc_fdtype: 0,
    };
    list(empty, |ptr, bytes| {
        // SAFETY: list provides bytes of writable proc_fdinfo records.
        unsafe { libc::proc_pidinfo(pid as i32, libc::PROC_PIDLISTFDS, 0, ptr, bytes) }
    })
}

pub(super) fn group(id: u32) -> Result<Vec<u32>> {
    const PROC_PGRP_ONLY: u32 = 2;
    Ok(list(0, |ptr, bytes| {
        // SAFETY: list provides bytes of writable pid_t records.
        unsafe { libc::proc_listpids(PROC_PGRP_ONLY, id, ptr, bytes) }
    })?)
}

fn children(parent: u32) -> Result<Vec<u32>> {
    const PROC_PPID_ONLY: u32 = 6;
    Ok(list(0, |ptr, bytes| {
        // SAFETY: list provides bytes of writable pid_t records.
        unsafe { libc::proc_listpids(PROC_PPID_ONLY, parent, ptr, bytes) }
    })?)
}

pub(super) fn parents(roots: &BTreeSet<u32>) -> Result<Vec<(u32, u32)>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = roots.clone();
    let mut pending = Vec::from_iter(roots.iter().copied());
    let mut result = Vec::new();
    while let Some(parent) = pending.pop() {
        ensure!(
            Instant::now() < deadline && seen.len() <= 65_536,
            "process tree inspection limit reached"
        );
        for child in children(parent)? {
            if seen.insert(child) && Process::read(child)?.is_some_and(|p| p.parent == parent) {
                result.push((child, parent));
                pending.push(child);
            }
        }
    }
    Ok(result)
}

/// The kernel binds an audit token to one process incarnation, including
/// its PID version. Treat all words as opaque, even in a recovery record.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub(crate) struct AuditToken([u32; 8]);

unsafe extern "C" {
    fn parcela_task_token(pid: i32, token: *mut [u32; 8]) -> i32;
    fn parcela_signal_token(token: *mut [u32; 8], signal: i32) -> i32;
}

impl AuditToken {
    pub(crate) fn pin(pid: u32) -> Result<Self> {
        ensure!(pid > 1 && pid <= i32::MAX as u32, "invalid task PID");
        let mut task = Self([0; 8]);
        // SAFETY: the SDK adapter checks the size of the opaque audit token.
        let error = unsafe { parcela_task_token(pid as i32, &mut task.0) };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error))
                .context("macOS process audit token unavailable");
        }
        Ok(task)
    }

    fn signal(mut self, signal: i32) -> Result<()> {
        // Darwin rejects signal zero. A successful pin suffices for a
        // liveness check. Actual signals always use the kernel audit token.
        if signal != 0 {
            // SAFETY: the token came directly from task_info, remains
            // owned here and has the exact size required by libproc.
            let error = unsafe { parcela_signal_token(&mut self.0, signal) };
            if error != 0 {
                return Err(io::Error::from_raw_os_error(error))
                    .context("cannot signal registered macOS task");
            }
        }
        Ok(())
    }
}

fn session(pid: u32) -> Result<Option<u32>> {
    // SAFETY: getsid takes only a numeric PID.
    let id = unsafe { libc::getsid(pid as i32) };
    if id < 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(None);
        }
        return Err(error).context("cannot inspect macOS session");
    }
    Ok(Some(id as u32))
}

// Also find background jobs that created a separate group in our session.
// Inspect only session IDs until membership is proven. A setuid transition
// inside the original group is an error and cannot authorize a signal.
fn session_members(leader: u32) -> Result<Vec<u32>> {
    const PROC_UID_ONLY: u32 = 4;
    let mut candidates = list(0, |ptr, bytes| {
        // SAFETY: list provides bytes of writable pid_t records.
        unsafe { libc::proc_listpids(PROC_UID_ONLY, libc::geteuid(), ptr, bytes) }
    })?;
    candidates.extend(group(leader)?);
    candidates.sort_unstable();
    candidates.dedup();
    let mut members = Vec::new();
    for pid in candidates {
        if pid != leader && session(pid)? == Some(leader) && Process::read(pid)?.is_some() {
            members.push(pid);
        }
    }
    Ok(members)
}

fn registered(pid: u32, token: &str) -> Result<bool> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as i32];
    let mut bytes = [0u8; 16 * 1024];
    let mut len = bytes.len();
    // SAFETY: a read-only sysctl on a verified, same-account session
    // leader. Neither the executable path nor the arguments are logged.
    let result = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as u32,
            bytes.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error())
            .context("cannot verify native command registration");
    }
    // KERN_PROCARGS2: argc, executable path, NUL padding, argv[0], ...
    ensure!(
        (5..=bytes.len()).contains(&len),
        "invalid native command registration"
    );
    let args = &bytes[4..len];
    let end = args
        .iter()
        .position(|b| *b == 0)
        .context("missing executable name")?;
    let start = args[end..]
        .iter()
        .position(|b| *b != 0)
        .context("missing launch token")?
        + end;
    Ok(args[start..]
        .strip_prefix(token.as_bytes())
        .is_some_and(|tail| tail.first() == Some(&0)))
}

pub(crate) fn signal_session(
    id: &super::Identity,
    token: &str,
    saved: AuditToken,
    signal: i32,
) -> Result<bool> {
    ensure!(
        id.pid > 1
            && id.pid <= i32::MAX as u32
            && id.birth > 0
            && id.boot.len() == 36
            && !uuid::Uuid::parse_str(&id.boot)?.is_nil(),
        "invalid native command identity"
    );
    if id.boot != super::boot_id()? {
        return Ok(false);
    }
    let gone = || -> Result<bool> {
        if super::Identity::read(id.pid)?.as_ref() == Some(id) {
            return Ok(false);
        }
        ensure!(
            session_members(id.pid)?.is_empty(),
            "session leader changed while its processes remain"
        );
        Ok(true)
    };
    if gone()? {
        return Ok(false);
    }
    let deliver = || -> Result<()> {
        let task = AuditToken::pin(id.pid)?;
        let p = Process::read(id.pid)?.context("session leader disappeared")?;
        ensure!(
            task == saved
                && p.same_user()
                && p.uid != 0
                && p.group == id.pid
                && p.birth == id.birth
                && session(id.pid)? == Some(id.pid)
                && registered(id.pid, token)?
                && super::Identity::read(id.pid)?.as_ref() == Some(id),
            "native session ownership changed"
        );
        task.signal(signal)
    };
    match deliver() {
        Ok(()) => Ok(true),
        Err(_) if gone()? => Ok(false),
        Err(error) => Err(error),
    }
}

/// Called only from the still-live session leader. An unrelated process
/// cannot join this private session. Re-check identity around each pin.
pub(crate) fn drain_session() -> Result<bool> {
    let leader = std::process::id();
    ensure!(
        session(leader)? == Some(leader),
        "missing isolated native session"
    );
    let mut members = session_members(leader)?;
    // A still-unreaped direct child remains ours even if it called setsid.
    members.extend(children(leader)?);
    members.sort_unstable();
    members.dedup();
    for &pid in &members {
        let Some(p) = Process::read(pid)? else {
            continue;
        };
        ensure!(p.same_user(), "native command account changed");
        let still_ours = || -> Result<bool> {
            let Some(now) = Process::read(pid)? else {
                return Ok(false);
            };
            ensure!(now.same_user(), "native command account changed");
            Ok(now.birth == p.birth && (now.parent == leader || session(pid)? == Some(leader)))
        };
        let deliver = || -> Result<()> {
            let task = AuditToken::pin(pid)?;
            ensure!(still_ours()?, "native child ownership changed");
            task.signal(libc::SIGKILL)
        };
        if let Err(error) = deliver()
            && still_ours()?
        {
            return Err(error);
        }
    }
    Ok(members.is_empty())
}

/// Mark open non-stdio descriptors close-on-exec in the forked child.
/// The private re-exec entrypoint also closes newly inherited descriptors
/// before parsing the job or installing signal observers.
pub(crate) fn launch_fds() -> Result<Vec<i32>> {
    Ok(descriptors(std::process::id())?
        .into_iter()
        .map(|entry| entry.proc_fd)
        .filter(|fd| *fd > 2)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::AuditToken;
    use crate::process::{Identity, OwnedChild, VerifiedListener};
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        os::{fd::OwnedFd, unix::process::CommandExt},
        process::{Command, Stdio},
    };

    #[test]
    fn same_pid_exec_invalidates_signal_authority_and_inherited_listener() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg("echo before; read gate; exec /bin/sh -c 'echo after; read done'")
            .current_dir(dir.path())
            .env_clear()
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(OwnedFd::from(listener))
            .spawn()
            .unwrap();
        let mut gate = child.stdin.take().unwrap();
        let mut replies = BufReader::new(child.stdout.take().unwrap()).lines();
        let child = OwnedChild::from_child(child);
        assert_eq!(replies.next().unwrap().unwrap(), "before");
        let identity = Identity::read(child.id()).unwrap().unwrap();
        let task = AuditToken::pin(child.id()).unwrap();
        let original = VerifiedListener::pin(&identity, port).unwrap().unwrap();
        writeln!(gate, "go").unwrap();
        assert_eq!(replies.next().unwrap().unwrap(), "after");
        assert!(identity.alive());
        assert_ne!(task, AuditToken::pin(child.id()).unwrap());
        assert!(task.signal(libc::SIGTERM).is_err());
        assert!(original.revalidate().is_err());
        let restored = VerifiedListener::pin(&identity, port).unwrap().unwrap();
        assert_ne!(original.stamp(), restored.stamp());
        writeln!(gate, "stop").unwrap();
    }
}
