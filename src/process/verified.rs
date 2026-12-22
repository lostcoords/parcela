//! Agent-side TCP admission. A port is a reservation, never a destination
//! chosen by a client. Keep this proof with one publication only.

mod batch;
use super::Identity;
use anyhow::{Context, Result, ensure};
pub(crate) use batch::ScanBatch;
use std::{net::SocketAddr, os::fd::AsFd, time::Duration};
use tokio::{net::TcpStream, task::spawn_blocking, time::timeout};

#[cfg(target_os = "linux")]
mod diag;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::tcp::{ListeningSocket, darwin_listeners};

#[cfg(target_os = "macos")]
use {
    super::AuditToken as Leader,
    macos::{Socket, listeners, locate, verify_leader},
};
#[cfg(target_os = "linux")]
use {
    diag::{Socket, listeners},
    linux::{locate, verify_leader},
    std::os::fd::OwnedFd as Leader,
};

/// Persisted evidence of the TCP sockets that answered readiness. A fresh
/// pin must match this record before publication, even after agent recovery.
/// The record alone never authorizes a connection.
#[derive(Debug, Clone, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListenerStamp {
    root: Identity,
    // Darwin can also distinguish an exec retaining the same PID,
    // process start time and inherited listener.
    #[cfg(target_os = "macos")]
    leader: Leader,
    // The session leader is normally a wrapper. Every listening socket
    // needs the identity of the actual holder that answered readiness.
    #[cfg(target_os = "macos")]
    holders: Vec<Leader>,
    sockets: Vec<(SocketAddr, u64)>,
}

impl ListenerStamp {
    /// During exit the holder can lose its file table before the kernel
    /// removes the socket. This weaker check can only delay a failure
    /// after withdrawal. A new socket, even at the same address, fails.
    pub(crate) fn closing(&self, port: u16) -> Result<bool> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        return Ok(listeners(port)?
            .iter()
            .all(|s| self.sockets.contains(&(s.address, s.cookie))));
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = port;
            anyhow::bail!("native TCP listener verification is unavailable on this platform")
        }
    }
}

/// Pin the live leader separately from the durable birth and boot record.
/// Every declaration shares the same binding and revalidation rules.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Debug)]
struct Proof {
    root: Identity,
    leader: Leader,
    bindings: Vec<(Socket, Holder)>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Debug)]
struct Holder {
    pid: u32,
    birth: u64,
    fd: i32,
    #[cfg(target_os = "macos")]
    task: Leader,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Proof {
    fn pin(root: &Identity, port: u16) -> Result<Option<Self>> {
        ensure!(
            root.pid > 1 && root.birth > 0 && !uuid::Uuid::parse_str(&root.boot)?.is_nil(),
            "invalid supervised identity"
        );
        #[cfg(target_os = "linux")]
        let leader = super::open_pidfd(root.pid)?;
        #[cfg(target_os = "macos")]
        let leader = Leader::pin(root.pid)?;
        verify_leader(root, &leader)?;
        let sockets = listeners(port)?;
        if sockets.is_empty() {
            verify_leader(root, &leader)?;
            return Ok(None);
        }
        let mut bindings = Vec::new();
        for socket in sockets {
            let owner = locate(root, &socket, root.pid)?.with_context(|| {
                format!(
                    "no supervised file descriptor owns {}, refusing TCP access",
                    socket.address
                )
            })?;
            bindings.push((socket, owner));
        }
        let proof = Self {
            root: root.clone(),
            leader,
            bindings,
        };
        proof.revalidate()?;
        Ok(Some(proof))
    }

    fn stamp(&self) -> ListenerStamp {
        ListenerStamp {
            root: self.root.clone(),
            #[cfg(target_os = "macos")]
            leader: self.leader,
            #[cfg(target_os = "macos")]
            holders: self.bindings.iter().map(|(_, owner)| owner.task).collect(),
            sockets: self
                .bindings
                .iter()
                .map(|(s, _)| (s.address, s.cookie))
                .collect(),
        }
    }

    fn address(&self) -> SocketAddr {
        // The native adapters return at most one socket per family, IPv4 first.
        self.bindings[0].0.address
    }

    fn revalidate(&self) -> Result<()> {
        self.check(&listeners(self.address().port())?)
    }

    fn check(&self, current: &[Socket]) -> Result<()> {
        ensure!(
            current.iter().eq(self.bindings.iter().map(|(s, _)| s)),
            "listener changed on port {}, withdraw the route and check readiness again",
            self.address().port()
        );
        for (socket, holder) in &self.bindings {
            ensure!(
                holder.matches(&self.root, socket)?,
                "socket ownership changed at {}",
                socket.address
            );
        }
        verify_leader(&self.root, &self.leader)
    }
}

/// An exact set of loopback listeners held by one supervised process group.
/// Clone the evidence within a publication. A different socket, even in the
/// same group on the same port, requires fresh readiness and publication.
#[derive(Debug, Clone)]
pub struct VerifiedListener {
    stamp: ListenerStamp,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    proof: std::sync::Arc<Proof>,
}

/// Evidence for exactly one accepted stream. Kept only as long as its
/// original relay. An idle connection cannot follow a listener replacement.
pub(crate) struct Accepted {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    socket: Socket,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    holder: Holder,
    #[cfg(target_os = "linux")]
    client: SocketAddr,
}

impl Accepted {
    // The caller must separately prove the current listener set.
    pub(crate) fn verify_holder(&self, listener: &VerifiedListener) -> Result<()> {
        #[cfg(target_os = "linux")]
        ensure!(
            diag::connected(listener.address(), self.client)? == self.socket,
            "accepted socket changed"
        );
        // Darwin matches the PCB generation on the original descriptor.
        // Linux additionally compares the reverse tuple and kernel cookie.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        ensure!(
            self.holder.matches(&listener.proof.root, &self.socket)?,
            "accepted socket owner changed"
        );
        Ok(())
    }
}

impl PartialEq for VerifiedListener {
    fn eq(&self, other: &Self) -> bool {
        self.same_binding(other)
    }
}

impl Eq for VerifiedListener {}

impl VerifiedListener {
    pub fn stamp(&self) -> &ListenerStamp {
        &self.stamp
    }

    pub fn same_binding(&self, other: &Self) -> bool {
        self.stamp == other.stamp
    }

    /// Check a mandatory port before there is a process to pin.
    pub(crate) fn bound(port: u16) -> Result<bool> {
        ensure!(port != 0, "a leased TCP port is required");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        return Ok(!listeners(port)?.is_empty());
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        anyhow::bail!("native TCP listener verification is unavailable on this platform")
    }

    /// `root` must be the identity saved at spawn, never a PID inferred from
    /// the port. Pin each declared TCP port, including non-HTTP services.
    /// Returns None only while there are no listeners on either family.
    pub fn pin(root: &Identity, port: u16) -> Result<Option<Self>> {
        ensure!(port != 0, "a leased TCP port is required");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            Ok(Proof::pin(root, port)?.map(|proof| Self {
                stamp: proof.stamp(),
                proof: std::sync::Arc::new(proof),
            }))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = root;
            anyhow::bail!("native TCP listener verification is unavailable on this platform")
        }
    }

    /// For diagnostics. Use `connect` for probes and upstream requests.
    pub fn address(&self) -> SocketAddr {
        self.stamp.sockets[0].0
    }

    /// Repeat before lease renewal. An error invalidates the publication.
    pub fn revalidate(&self) -> Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        return self.proof.revalidate();
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        anyhow::bail!("native TCP listener verification is unavailable on this platform")
    }

    /// Verify an already selected group of handles against live kernel
    /// state. Preserve a separate outcome for every service.
    pub(crate) fn revalidate_group(group: &[&Self]) -> Vec<bool> {
        #[cfg(target_os = "macos")]
        if group.len() > 1 {
            return macos::tcp::revalidate(group);
        }
        group
            .iter()
            .map(|listener| listener.revalidate().is_ok())
            .collect()
    }

    pub(crate) fn belongs_to(&self, root: &Identity) -> bool {
        self.stamp.root == *root
    }

    /// Check the actual connected socket before passing it to an HTTP client.
    /// This can block while the backend is accepting the connection.
    pub fn verify_connected(&self, stream: &impl AsFd) -> Result<()> {
        self.accepted(stream).map(drop)
    }

    fn accepted(&self, stream: &impl AsFd) -> Result<Accepted> {
        let stream = std::net::TcpStream::from(stream.as_fd().try_clone_to_owned()?);
        let client = stream.local_addr()?;
        ensure!(
            stream.peer_addr()? == self.address() && client.ip().is_loopback(),
            "connection does not reach the verified loopback listener"
        );
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        return self.proof.verify_connected(&stream, client);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        anyhow::bail!("native TCP listener verification is unavailable on this platform")
    }

    /// Never give the caller a socket until the backend has accepted it into
    /// the verified group. No connection retry or request bytes in this step.
    pub async fn connect(&self) -> Result<TcpStream> {
        self.connect_verified(|| Ok(()), || Ok(()))
            .await
            .map(|(stream, _, ())| stream)
    }

    // Run caller ownership checks on the same two blocking jobs as the
    // listener proofs. TCP connect itself stays asynchronous and cancellable.
    pub(crate) async fn connect_verified<T: Send + 'static>(
        &self,
        before: impl FnOnce() -> Result<T> + Send + 'static,
        after: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Result<(TcpStream, Accepted, T)> {
        let listener = self.clone();
        timeout(Duration::from_secs(2), async move {
            let (listener, state) = spawn_blocking(move || -> Result<_> {
                let state = before()?;
                listener.revalidate()?;
                Ok((listener, state))
            })
            .await??;
            let stream = TcpStream::connect(listener.address()).await?;
            stream.set_nodelay(true)?;
            spawn_blocking(move || {
                let accepted = listener.accepted(&stream)?;
                after()?;
                Ok((stream, accepted, state))
            })
            .await?
        })
        .await
        .context("timed out verifying the supervised TCP connection")?
    }
}
