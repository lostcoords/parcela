//! Hyper's HTTP/1 server does not expose an interim response API. Serialize
//! only a fixed 103 and validated Link fields, before yielding the final
//! response to Hyper. HTTP/2 uses its own native informational API.
#[cfg(test)]
mod tests;

use super::forward::Interim;
use hyper::{StatusCode, header};
use std::{
    future::poll_fn,
    io,
    pin::{Pin, pin},
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
};
use tokio::io::AsyncWrite;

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
    pub async fn write_hint(&mut self, Interim { op, response }: Interim) -> io::Result<()> {
        if response.status() != StatusCode::EARLY_HINTS || !op.active() {
            return Ok(());
        }
        let mut encoded = b"HTTP/1.1 103 Early Hints\r\n".to_vec();
        for value in response.headers().get_all(header::LINK) {
            encoded.extend_from_slice(b"Link: ");
            encoded.extend_from_slice(value.as_bytes());
            encoded.extend_from_slice(b"\r\n");
        }
        encoded.extend_from_slice(b"\r\n");
        // The request future isn't polled while writing a hint. Check before
        // every write and flush, even across short writes in the same poll.
        let mut revoked = pin!(op.revoked());
        let mut remaining = encoded.as_slice();
        poll_fn(|cx| {
            loop {
                if revoked.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
                }
                let writer = Pin::new(&mut *self);
                if remaining.is_empty() {
                    return writer.poll_flush(cx);
                }
                let n = ready!(writer.poll_write(cx, remaining))?;
                if n == 0 {
                    return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                }
                remaining = &remaining[n..];
            }
        })
        .await
    }
}
