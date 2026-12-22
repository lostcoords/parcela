//! The edge asks for a stream to the registered service. Callers cannot
//! supply a destination through HTTP, headers or a publication message.
use std::{io, pin::Pin};
use tokio::io::{AsyncRead, AsyncWrite};

pub trait Transport: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Transport for T {}

pub type Channel = Box<dyn Transport>;
pub type Opening<'a> = Pin<Box<dyn Future<Output = io::Result<Channel>> + Send + 'a>>;

/// A local request carries no HTTP data. The edge selects a random identity
/// for a reusable transport. Its exclusive authenticated check channel
/// never carries application bytes.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalRequest {
    pub started: std::time::Duration,
    pub connection: LocalConnection,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalConnection {
    Once,
    New(uuid::Uuid),
    Check(uuid::Uuid),
}

pub trait Backend: Send + Sync + 'static {
    /// Consult the already-loaded binding on each admission, including on
    /// a long-lived HTTP/2 connection after its certificate expired.
    fn available(&self) -> bool {
        true
    }
    fn open(&self) -> Opening<'_>;

    /// Only local app backends that authenticate every checkout opt in.
    /// Only a check can return its previous, dedicated control channel.
    fn local(&self, _request: LocalRequest, _control: Option<Channel>) -> Option<Opening<'_>> {
        None
    }
}

#[cfg(test)]
impl Backend for std::net::SocketAddrV4 {
    fn open(&self) -> Opening<'_> {
        Box::pin(async { Err(io::Error::other("no fixture stream")) })
    }
}
