pub(super) mod tcp;

use super::{Holder, Proof};
use crate::process::{
    AuditToken, Identity,
    darwin::{self, Process},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    net::{SocketAddr, TcpStream},
    os::fd::AsRawFd,
    time::{Duration, Instant},
};
use tcp::Snapshot;
pub(super) use tcp::Socket;

pub(super) fn listeners(port: u16) -> Result<Vec<Socket>> {
    Ok(Snapshot::read(port, None)?.listeners)
}

impl Proof {
    pub(super) fn verify_connected(
        &self,
        stream: &TcpStream,
        client: SocketAddr,
    ) -> Result<super::Accepted> {
        let (listener, preferred) = &self.bindings[0];
        let server = listener.address;
        let read = || Snapshot::read(server.port(), Some((server, client)));
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut before = read()?;
        self.check(&before.listeners)?;
        let local = before
            .client
            .as_ref()
            .context("missing client TCP socket")?;
        let verify_client = || {
            ensure!(
                local.matches(std::process::id(), stream.as_raw_fd())?,
                "connected descriptor does not match the TCP socket"
            );
            Ok::<_, anyhow::Error>(())
        };
        verify_client()?;

        // connect can finish before the server's PCB is visible. Keep
        // checking this exact client descriptor, never make a second dial.
        while before.accepted.is_none() {
            ensure!(Instant::now() < deadline, "missing reverse TCP socket");
            std::thread::sleep(Duration::from_millis(1));
            let now = read()?;
            ensure!(
                now.client == before.client && now.listeners == before.listeners,
                "backend connection or listener changed"
            );
            verify_client()?;
            before.accepted = now.accepted;
        }
        let accepted = before
            .accepted
            .as_ref()
            .context("missing reverse TCP socket")?;
        // XNU increments the TCP PCB generation on allocation. An older
        // accepted stream cannot belong to a freshly rebound listener.
        ensure!(
            local.cookie != accepted.cookie && accepted.cookie > listener.cookie,
            "ambiguous TCP connection or stream predating its listener"
        );

        // Queued connections and a descriptor in transit between workers
        // have no current holder. Retry only the same generation and tuple.
        loop {
            if let Some(holder) = locate(&self.root, accepted, preferred.pid)? {
                let after = read()?;
                ensure!(before == after, "backend connection or listener changed");
                self.check(&after.listeners)?;
                verify_client()?;
                if holder.matches(&self.root, accepted)? {
                    return Ok(super::Accepted {
                        socket: accepted.clone(),
                        holder,
                    });
                }
            }
            ensure!(
                Instant::now() < deadline,
                "no accepted socket on {server}, no supervised file descriptor holds this connection"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

pub(super) fn verify_leader(root: &Identity, leader: &AuditToken) -> Result<()> {
    ensure!(
        Identity::read(root.pid)?.as_ref() == Some(root) && AuditToken::pin(root.pid)? == *leader,
        "service birth or boot identity changed"
    );
    member(root, root.pid)
}

fn member(root: &Identity, mut pid: u32) -> Result<()> {
    for _ in 0..64 {
        let process = Process::read(pid)?.context("TCP owner disappeared")?;
        ensure!(
            process.same_user() && process.group == root.pid && process.birth >= root.birth,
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

impl Holder {
    pub(super) fn matches(&self, root: &Identity, socket: &Socket) -> Result<bool> {
        member(root, self.pid)?;
        Ok(socket.matches(self.pid, self.fd)?
            && Process::read(self.pid)?
                .is_some_and(|p| p.same_user() && p.birth == self.birth && p.group == root.pid)
            && AuditToken::pin(self.pid)? == self.task)
    }
}

pub(super) fn locate(root: &Identity, socket: &Socket, preferred: u32) -> Result<Option<Holder>> {
    let mut remaining = 65_536usize;
    let mut group = darwin::group(root.pid)?;
    // A prefork server can have several live holders. A snapshot's
    // enumeration order is not a lasting choice of readiness identity.
    group.sort_unstable();
    ensure!(
        group.len() <= 1024,
        "too many service processes to verify TCP ownership"
    );
    for pid in std::iter::once(preferred).chain(group.into_iter().filter(|p| *p != preferred)) {
        let Some(process) = Process::read(pid)? else {
            continue;
        };
        if !process.same_user() || process.group != root.pid {
            continue;
        }
        let fds = match darwin::descriptors(pid) {
            Ok(fds) => fds,
            Err(e) if e.raw_os_error() == Some(libc::ESRCH) => continue,
            Err(e) => return Err(e).context("cannot inspect service file descriptors"),
        };
        remaining = remaining
            .checked_sub(fds.len())
            .context("TCP owner inspection limit reached")?;
        for fd in fds {
            if fd.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32
                && socket.matches(pid, fd.proc_fd)?
            {
                return Ok(Some(Holder {
                    pid,
                    birth: process.birth,
                    fd: fd.proc_fd,
                    task: AuditToken::pin(pid)?,
                }));
            }
        }
    }
    Ok(None)
}
