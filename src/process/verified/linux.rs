use super::diag::{self, Socket};
use crate::process::{Identity, LinuxProcess};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    io::{self, Read},
    net::SocketAddr,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::MetadataExt,
    },
    time::{Duration, Instant},
};

/// The supervisor saves the group leader's birth and boot identities at
/// spawn. A pidfd subsequently pins that exact process across checks.
#[derive(Debug)]
pub(super) struct Proof {
    root: Identity,
    pidfd: OwnedFd,
    bindings: Vec<(Socket, Holder)>,
}

impl Proof {
    pub fn pin(root: &Identity, port: u16) -> Result<Option<Self>> {
        ensure!(
            root.pid > 1 && root.birth > 0,
            "invalid supervised identity"
        );
        ensure!(
            !uuid::Uuid::parse_str(&root.boot)?.is_nil(),
            "invalid service boot identity"
        );
        let pidfd = open_pidfd(root.pid)?;
        verify_leader(root, &pidfd)?;
        let sockets = diag::listeners(port)?;
        if sockets.is_empty() {
            verify_leader(root, &pidfd)?;
            return Ok(None);
        }
        let bindings = sockets
            .into_iter()
            .map(|socket| {
                let holder = locate(root, &socket, root.pid)?.with_context(|| {
                    format!(
                        "no supervised file descriptor owns {}, refusing TCP access",
                        socket.address
                    )
                })?;
                Ok((socket, holder))
            })
            .collect::<Result<_>>()?;
        let proof = Self {
            root: root.clone(),
            pidfd,
            bindings,
        };
        proof.revalidate()?;
        Ok(Some(proof))
    }

    pub fn stamp(&self) -> super::ListenerStamp {
        super::ListenerStamp {
            root: self.root.clone(),
            sockets: self
                .bindings
                .iter()
                .map(|(socket, _)| (socket.address, socket.cookie))
                .collect(),
        }
    }

    pub fn address(&self) -> SocketAddr {
        // The dump visits IPv4 first, with at most one socket per family.
        self.bindings[0].0.address
    }

    pub fn revalidate(&self) -> Result<()> {
        let address = self.address();
        let current = diag::listeners(address.port())?;
        ensure!(
            current
                .iter()
                .eq(self.bindings.iter().map(|(socket, _)| socket)),
            "listener changed on port {}, withdraw the route and check readiness again",
            address.port()
        );
        for (socket, holder) in &self.bindings {
            ensure!(
                holder.matches(&self.root, socket)?,
                "socket ownership changed at {}",
                socket.address
            );
        }
        verify_leader(&self.root, &self.pidfd)
    }

    pub fn verify_connected(&self, client: SocketAddr) -> Result<()> {
        let server = self.address();
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut accepted = diag::connected(server, client)?;
        // TCP connect can succeed while the connection is still queued.
        // The kernel supplies no inode until accept creates a file object.
        let cookie = accepted.cookie;
        while accepted.inode == 0 {
            ensure!(
                Instant::now() < deadline,
                "no accepted socket on {server}, check service load and TCP_DEFER_ACCEPT"
            );
            std::thread::sleep(Duration::from_millis(1));
            accepted = diag::connected(server, client)?;
            ensure!(accepted.cookie == cookie, "queued TCP socket changed");
        }

        // A dispatcher (e.g. Node cluster) can transfer the accepted FD
        // to a worker during the scan. Only re-observe that exact socket
        // in this group. Never retry connect or write application bytes.
        for delay in [0, 1, 2, 4] {
            if delay != 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            self.revalidate()?;
            let holder = locate(&self.root, &accepted, self.bindings[0].1.pid)?;
            ensure!(
                diag::connected(server, client)? == accepted,
                "accepted TCP socket changed"
            );
            if let Some(owner) = holder
                && owner.matches(&self.root, &accepted)?
            {
                return Ok(());
            }
        }
        bail!("no supervised file descriptor owns the accepted connection on {server}")
    }
}

fn open_pidfd(pid: u32) -> Result<OwnedFd> {
    // SAFETY: pidfd_open takes a PID and zero flags, no pointers.
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if raw < 0 {
        return Err(io::Error::last_os_error())
            .context("cannot pin supervisor process with pidfd_open");
    }
    // SAFETY: the kernel returned a new, owned close-on-exec descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(raw as i32) })
}

fn verify_leader(root: &Identity, pidfd: &OwnedFd) -> Result<()> {
    ensure!(
        Identity::read(root.pid)?.as_ref() == Some(root),
        "service birth or boot identity changed"
    );
    member(root, root.pid)?;
    let mut event = libc::pollfd {
        fd: pidfd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll receives exactly one valid pollfd, with no timeout wait.
    ensure!(
        unsafe { libc::poll(&raw mut event, 1, 0) } == 0,
        "service group leader exited"
    );
    Ok(())
}

fn uid() -> u32 {
    // SAFETY: geteuid has no arguments.
    unsafe { libc::geteuid() }
}

/// Group membership alone is insufficient: a sibling in the same login
/// session can join another group. Follow the live parent chain back to
/// the supervised leader and check the holder's identity on both sides.
fn member(root: &Identity, mut pid: u32) -> Result<()> {
    for _ in 0..64 {
        let process = LinuxProcess::read(pid)?.context("TCP owner disappeared")?;
        ensure!(
            process.group == root.pid
                && process.birth >= root.birth
                && fs::metadata(format!("/proc/{pid}"))?.uid() == uid(),
            "TCP owner is outside the supervised service group"
        );
        if pid == root.pid {
            ensure!(process.birth == root.birth, "service group leader replaced");
            return Ok(());
        }
        pid = process.parent;
    }
    bail!("cannot prove TCP ownership through a deep process tree")
}

#[derive(Debug)]
struct Holder {
    pid: u32,
    birth: u64,
    fd: u32,
}

impl Holder {
    fn matches(&self, root: &Identity, socket: &Socket) -> Result<bool> {
        member(root, self.pid)?;
        let path = format!("/proc/{}/fd/{}", self.pid, self.fd);
        let link = match fs::read_link(path) {
            Ok(link) => link,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        Ok(socket.uid == uid()
            && link.as_os_str() == inode_name(socket.inode).as_str()
            && LinuxProcess::read(self.pid)?
                .is_some_and(|p| p.birth == self.birth && p.group == root.pid))
    }
}

fn inode_name(inode: u32) -> String {
    format!("socket:[{inode}]")
}

/// Search only the supervised subtree. Most connections are accepted by the
/// known listener holder. Forking servers may instead hand off to workers.
/// Cap work even for a process that is continuously creating descriptors.
fn locate(root: &Identity, socket: &Socket, preferred: u32) -> Result<Option<Holder>> {
    ensure!(
        socket.uid == uid() && socket.inode != 0,
        "unverified owner at {}",
        socket.address
    );
    let expected = inode_name(socket.inode);
    let mut remaining = 65_536_u32;
    let mut queue = vec![root.pid];
    if preferred != root.pid {
        queue.push(preferred);
    }
    while let Some(pid) = queue.pop() {
        let Some(process) = LinuxProcess::read(pid)? else {
            continue;
        };
        if process.group != root.pid {
            continue;
        }
        for entry in fs::read_dir(format!("/proc/{pid}/fd"))? {
            remaining = remaining
                .checked_sub(1)
                .context("TCP owner inspection limit reached")?;
            let entry = entry?;
            match fs::read_link(entry.path()) {
                Ok(link) if link.as_os_str() == expected.as_str() => {
                    let holder = Holder {
                        pid,
                        birth: process.birth,
                        fd: entry.file_name().to_str().context("invalid FD")?.parse()?,
                    };
                    return Ok(Some(holder));
                }
                // A file closing during the scan carries no ownership evidence.
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        for task in fs::read_dir(format!("/proc/{pid}/task"))? {
            remaining = remaining
                .checked_sub(1)
                .context("TCP owner inspection limit reached")?;
            let mut children = String::new();
            fs::File::open(task?.path().join("children"))?
                .take(8193)
                .read_to_string(&mut children)?;
            ensure!(
                children.len() <= 8192,
                "too many service children to verify TCP ownership"
            );
            for child in children.split_ascii_whitespace() {
                let child = child.parse::<u32>()?;
                if child != preferred {
                    ensure!(
                        queue.len() < 1024,
                        "too many service children to verify TCP ownership"
                    );
                    queue.push(child);
                }
            }
        }
    }
    Ok(None)
}
