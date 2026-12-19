//! Hyper's HTTP/1 server does not expose an interim response API. Serialize
//! only a fixed 103 and validated Link fields, before yielding the final
//! response to Hyper. HTTP/2 uses its own native informational API.
use hyper::{Response, header};
use std::{
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use tokio::io::{AsyncWrite, AsyncWriteExt};

pub(super) struct Writer<T>(Arc<Mutex<T>>);
impl<T> Writer<T> {
    pub fn new(writer: T) -> Self {
        Self(Arc::new(Mutex::new(writer)))
    }
}

impl<T> Clone for Writer<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Writer<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut *self.0.lock().expect("HTTP writer")).poll_write(cx, buf)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.0.lock().expect("HTTP writer")).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.0.lock().expect("HTTP writer")).poll_shutdown(cx)
    }
}

impl<T: AsyncWrite + Unpin> Writer<T> {
    pub async fn write_hint(&mut self, response: Response<()>) -> io::Result<()> {
        if response.status().as_u16() != 103 {
            return Ok(());
        }
        let mut encoded = b"HTTP/1.1 103 Early Hints\r\n".to_vec();
        for value in response.headers().get_all(header::LINK) {
            encoded.extend_from_slice(b"Link: ");
            encoded.extend_from_slice(value.as_bytes());
            encoded.extend_from_slice(b"\r\n");
        }
        encoded.extend_from_slice(b"\r\n");
        self.write_all(&encoded).await?;
        self.flush().await
    }
}
