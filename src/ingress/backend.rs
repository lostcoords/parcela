//! The edge asks for a stream to the registered service. Callers cannot
//! supply a destination through HTTP, headers or a publication message.
use std::{io, pin::Pin};
use tokio::io::{AsyncRead, AsyncWrite};

pub trait Transport: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Transport for T {}

pub type Channel = Box<dyn Transport>;
pub type Opening<'a> = Pin<Box<dyn Future<Output = io::Result<Channel>> + Send + 'a>>;

pub trait Backend: Send + Sync + 'static {
    /// Consult the already-loaded binding on each admission, including on
    /// a long-lived HTTP/2 connection after its certificate expired.
    fn available(&self) -> bool {
        true
    }
    fn open(&self) -> Opening<'_>;
}

#[cfg(test)]
impl Backend for std::net::SocketAddrV4 {
    fn open(&self) -> Opening<'_> {
        Box::pin(async { Err(io::Error::other("no fixture stream")) })
    }
}
