//! HTTP/1 serializes responses. A stalled writer can be cancelled by dropping
//! this one connection. The WebSocket task takes ownership after an upgrade.
use super::{
    forward::{self, Connection, FramePoll, Payload, Reply},
    framing::Framing,
    lease::Operation,
};
use http_body_util::BodyExt;
use hyper::{
    Request, StatusCode,
    body::{Body, Bytes, Incoming, SizeHint},
    header::{CONNECTION, HeaderValue},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::watch,
};

struct Wire<T>(T, Framing);

impl<T: AsyncRead + Unpin> AsyncRead for Wire<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.0).poll_read(cx, buf);
        if result.is_ready() {
            self.1.record(&buf.filled()[before..]);
        }
        result
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Wire<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

type Current = watch::Sender<Option<Arc<Operation>>>;
struct Sending(Payload, Current);

impl Drop for Sending {
    fn drop(&mut self) {
        self.1.send_replace(None);
    }
}

impl Body for Sending {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> FramePoll {
        Pin::new(&mut self.0).poll_frame(cx)
    }
    fn is_end_stream(&self) -> bool {
        self.0.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.0.size_hint()
    }
}

async fn handle(
    req: Request<Incoming>,
    connection: Arc<Connection>,
    framing: Framing,
    active: Current,
) -> Result<Reply, Infallible> {
    let (mut reply, close) = match framing.check() {
        Err(()) => (forward::empty(StatusCode::BAD_REQUEST), true),
        Ok(close) => {
            let upgrade = req.headers().contains_key(hyper::header::UPGRADE);
            let req = req.map(|body| body.map_err(io::Error::other).boxed_unsync());
            let reply = forward::handle(req, connection, None).await;
            let refused = upgrade && reply.status() != StatusCode::SWITCHING_PROTOCOLS;
            (reply, close || refused)
        }
    };
    if close {
        reply
            .headers_mut()
            .insert(CONNECTION, HeaderValue::from_static("close"));
    }
    if let Some(op) = reply.extensions_mut().remove::<Arc<Operation>>() {
        active.send_replace(Some(op));
        reply = reply.map(|body| Sending(body, active).boxed_unsync());
    }
    Ok(reply)
}

async fn cancelled(mut current: watch::Receiver<Option<Arc<Operation>>>) {
    loop {
        let op = current.borrow_and_update().clone();
        if let Some(op) = op {
            tokio::select! {
                _ = op.revoked() => return,
                result = current.changed() => if result.is_err() { return; },
            }
        } else if current.changed().await.is_err() {
            return;
        }
    }
}

pub(super) async fn serve<T>(io: T, connection: Arc<Connection>)
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let framing = Framing::default();
    let wire = Wire(io, framing.clone());
    let (active, current) = watch::channel(None);
    let svc =
        service_fn(move |req| handle(req, connection.clone(), framing.clone(), active.clone()));
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .max_headers(100)
        .max_buf_size(64 * 1024);
    tokio::select! {
        _ = builder.serve_connection(TokioIo::new(wire), svc).with_upgrades() => {},
        _ = cancelled(current) => {},
    }
}
