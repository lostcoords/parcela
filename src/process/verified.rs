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

/// An exact set of loopback listeners held by one supervised process group.
/// Clone the evidence within a publication. A different socket, even in the
/// same group on the same port, requires fresh readiness and publication.
#[derive(Debug, Clone)]
pub struct VerifiedListener {
    address: SocketAddr,
    #[cfg(target_os = "linux")]
    proof: std::sync::Arc<linux::Proof>,
}

impl VerifiedListener {
    /// `root` must be the identity saved at spawn, never a PID inferred from
    /// the port. Pin each declared TCP port, including non-HTTP services.
    /// Returns None only while there are no listeners on either family.
    pub fn pin(root: &Identity, port: u16) -> Result<Option<Self>> {
        ensure!(port != 0, "a leased TCP port is required");
        #[cfg(target_os = "linux")]
        {
            Ok(linux::Proof::pin(root, port)?.map(|proof| Self {
                address: proof.address(),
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
        self.address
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
            stream.peer_addr()? == self.address && client.ip().is_loopback(),
            "connection does not reach the verified loopback listener"
        );
        #[cfg(target_os = "linux")]
        {
            diag::verify_client(&stream, client, self.address)?;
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
            let stream = TcpStream::connect(after.address).await?;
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
