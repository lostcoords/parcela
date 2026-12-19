//! A successful body poll only transfers bytes into the HTTP codec. Keep
//! operations in the drain count through the transport's final flush. A
//! blocked socket may give a pending drain, never a false acknowledgement.
use super::{framing::Framing, lease::Operation};
use std::{
    io,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

#[derive(Clone, Default)]
pub(super) struct Flush(Arc<AtomicBool>);

impl Flush {
    pub fn begin(&self) {
        self.0.store(false, Ordering::Release);
    }
    pub fn complete(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

pub(super) trait Output: Unpin {
    fn before_write(&self, cx: &mut Context<'_>) -> io::Result<()>;
    fn flushed(&self);
}

impl Output for Flush {
    fn before_write(&self, _: &mut Context<'_>) -> io::Result<()> {
        self.begin();
        Ok(())
    }

    fn flushed(&self) {
        self.0.store(true, Ordering::Release);
    }
}

// HTTP/1 has a single encoding body, but a flush may cover several pipelined
// responses. Poll their cancellation on the connection's own waker so that
// socket readiness can never race ahead of a separate cancellation task.
type Revocation = Pin<Box<dyn Future<Output = ()> + Send>>;

#[derive(Default)]
struct Queue {
    encoding: Option<Revocation>,
    buffered: Vec<Revocation>,
    revoked: bool,
}

#[derive(Clone, Default)]
pub(super) struct Responses(Arc<Mutex<Queue>>);

impl Responses {
    pub fn pending(&self) -> bool {
        !self.0.lock().expect("flush queue").buffered.is_empty()
    }

    pub fn start(&self, op: Arc<Operation>) {
        let mut queue = self.0.lock().expect("flush queue");
        debug_assert!(queue.encoding.is_none());
        queue.encoding = Some(Box::pin(async move { op.revoked().await }));
    }

    pub fn encoded(&self) {
        let mut queue = self.0.lock().expect("flush queue");
        let op = queue.encoding.take().expect("encoding a response");
        queue.buffered.push(op);
    }
}

impl Output for Responses {
    fn before_write(&self, cx: &mut Context<'_>) -> io::Result<()> {
        let mut queue = self.0.lock().expect("flush queue");
        let Queue {
            encoding,
            buffered,
            revoked,
        } = &mut *queue;
        if *revoked
            || buffered
                .iter_mut()
                .chain(encoding)
                .any(|op| op.as_mut().poll(cx).is_ready())
        {
            *revoked = true;
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        Ok(())
    }

    fn flushed(&self) {
        self.0.lock().expect("flush queue").buffered.clear();
    }
}

pub(super) struct Wire<T, F> {
    pub io: T,
    pub framing: Option<Framing>,
    pub flush: F,
}

impl<T: AsyncRead + Unpin, F: Output> AsyncRead for Wire<T, F> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.io).poll_read(cx, buf);
        if result.is_ready()
            && let Some(framing) = &self.framing
        {
            framing.record(&buf.filled()[before..]);
        }
        result
    }
}

impl<T: AsyncWrite + Unpin, F: Output> AsyncWrite for Wire<T, F> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.flush.before_write(cx)?;
        Pin::new(&mut self.io).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.flush.before_write(cx)?;
        std::task::ready!(Pin::new(&mut self.io).poll_flush(cx))?;
        self.flush.flushed();
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // A buffered transport can flush application data on shutdown.
        self.flush.before_write(cx)?;
        std::task::ready!(Pin::new(&mut self.io).poll_shutdown(cx))?;
        self.flush.flushed();
        Poll::Ready(Ok(()))
    }
}
