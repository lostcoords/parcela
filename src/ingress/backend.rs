//! The edge asks for a stream to the registered service. Callers cannot
//! supply a destination through HTTP, headers or a publication message.
use std::{io, net::SocketAddrV4, pin::Pin};
use tokio::io::{AsyncRead, AsyncWrite};

pub trait Transport: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Transport for T {}

pub type Channel = Box<dyn Transport>;
pub type Opening<'a> = Pin<Box<dyn Future<Output = io::Result<Channel>> + Send + 'a>>;

pub trait Backend: Send + Sync + 'static {
    fn open(&self) -> Opening<'_>;
}

// For trusted, in-process loopback fixtures only. Never deserialize addresses
// into this type. In the installed service, the account agent dials the app.
impl Backend for SocketAddrV4 {
    fn open(&self) -> Opening<'_> {
        Box::pin(async move {
            if !self.ip().is_loopback() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "non-local backend",
                ));
            }
            let socket = tokio::net::TcpStream::connect(self).await?;
            socket.set_nodelay(true)?;
            Ok(Box::new(socket) as Channel)
        })
    }
}
