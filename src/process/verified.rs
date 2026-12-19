//! Agent-side TCP admission. A port is a reservation, never a destination
//! chosen by a client. Keep this proof with one publication only.

use super::Identity;
use anyhow::{Context, Result, ensure};
use std::{net::SocketAddr, os::fd::AsFd, time::Duration};
use tokio::{net::TcpStream, task::spawn_blocking, time::timeout};

#[cfg(target_os = "linux")]
mod diag;
#[cfg(target_os = "linux")]
mod linux;

/// Persisted evidence of the TCP sockets that answered readiness. A fresh
/// pin must match this record before publication, even after agent recovery.
/// The record alone never authorizes a connection.
#[derive(Debug, Clone, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListenerStamp {
    root: Identity,
    sockets: Vec<(SocketAddr, u64)>,
}

impl ListenerStamp {
    /// During exit the holder can lose its file table before the kernel
    /// removes the socket. This weaker check can only delay a failure
    /// after withdrawal. A new socket, even at the same address, fails.
    pub(crate) fn closing(&self, port: u16) -> Result<bool> {
        #[cfg(target_os = "linux")]
        return Ok(diag::listeners(port)?
            .iter()
            .all(|s| self.sockets.contains(&(s.address, s.cookie))));
        #[cfg(not(target_os = "linux"))]
        {
            let _ = port;
            anyhow::bail!("native TCP listener verification is unavailable on this platform")
        }
    }
}

/// An exact set of loopback listeners held by one supervised process group.
/// Clone the evidence within a publication. A different socket, even in the
/// same group on the same port, requires fresh readiness and publication.
#[derive(Debug, Clone)]
pub struct VerifiedListener {
    stamp: ListenerStamp,
    #[cfg(target_os = "linux")]
    proof: std::sync::Arc<linux::Proof>,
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
        #[cfg(target_os = "linux")]
        return Ok(!diag::listeners(port)?.is_empty());
        #[cfg(not(target_os = "linux"))]
        anyhow::bail!("native TCP listener verification is unavailable on this platform")
    }

    /// `root` must be the identity saved at spawn, never a PID inferred from
    /// the port. Pin each declared TCP port, including non-HTTP services.
    /// Returns None only while there are no listeners on either family.
    pub fn pin(root: &Identity, port: u16) -> Result<Option<Self>> {
        ensure!(port != 0, "a leased TCP port is required");
        #[cfg(target_os = "linux")]
        {
            Ok(linux::Proof::pin(root, port)?.map(|proof| Self {
                stamp: proof.stamp(),
                proof: std::sync::Arc::new(proof),
            }))
        }
        #[cfg(not(target_os = "linux"))]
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
        #[cfg(target_os = "linux")]
        return self.proof.revalidate();
        #[cfg(not(target_os = "linux"))]
        anyhow::bail!("native TCP listener verification is unavailable on this platform")
    }

    /// Check the actual connected socket before passing it to an HTTP client.
    /// This can block while the backend is accepting the connection.
    pub fn verify_connected(&self, stream: &impl AsFd) -> Result<()> {
        let stream = std::net::TcpStream::from(stream.as_fd().try_clone_to_owned()?);
        let client = stream.local_addr()?;
        ensure!(
            stream.peer_addr()? == self.address() && client.ip().is_loopback(),
            "connection does not reach the verified loopback listener"
        );
        #[cfg(target_os = "linux")]
        {
            diag::verify_client(&stream, client, self.address())?;
            self.proof.verify_connected(client)
        }
        #[cfg(not(target_os = "linux"))]
        anyhow::bail!("native TCP listener verification is unavailable on this platform")
    }

    /// Never give the caller a socket until the backend has accepted it into
    /// the verified group. No connection retry or request bytes in this step.
    pub async fn connect(&self) -> Result<TcpStream> {
        let before = self.clone();
        let after = self.clone();
        timeout(Duration::from_secs(2), async move {
            spawn_blocking(move || before.revalidate()).await??;
            let stream = TcpStream::connect(after.address()).await?;
            spawn_blocking(move || {
                after.verify_connected(&stream)?;
                Ok(stream)
            })
            .await?
        })
        .await
        .context("timed out verifying the supervised TCP connection")?
    }
}
