//! HTTP/1 serializes responses. A stalled writer can be cancelled by dropping
//! this one connection. The WebSocket task takes ownership after an upgrade.
use super::hints::Writer;
use super::output::{Flush, Wire};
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
use std::{io, pin::Pin, sync::Arc, task::Context, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, oneshot},
};

#[derive(Clone)]
struct Current {
    pending: Arc<std::sync::Mutex<Vec<oneshot::Sender<()>>>>,
    abort: mpsc::Sender<()>,
}

struct Sending(Payload, Current, Option<oneshot::Sender<()>>);

impl Drop for Sending {
    fn drop(&mut self) {
        if let Some(done) = self.2.take() {
            self.1.pending.lock().expect("flush queue").push(done);
        }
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

async fn handle<W: AsyncWrite + Unpin>(
    req: Request<Incoming>,
    connection: Arc<Connection>,
    framing: Framing,
    active: Current,
    mut hints: Writer<W>,
) -> io::Result<Reply> {
    let (mut reply, close) = match framing.check() {
        Err(()) => (forward::empty(StatusCode::BAD_REQUEST), true),
        Ok(close) => {
            let upgrade = req.headers().contains_key(hyper::header::UPGRADE);
            let req = req.map(|body| body.map_err(io::Error::other).boxed_unsync());
            // Hyper owns automatic 100 Continue. Suppress optional hints when
            // the body reader could still be writing an interim response, or
            // a preceding pipelined response is waiting for a flush.
            let send_hints = !req.headers().contains_key(hyper::header::EXPECT)
                && active.pending.lock().expect("flush queue").is_empty();
            let (tx, mut rx) = mpsc::channel(4);
            let task = forward::handle(req, connection, send_hints.then_some(tx));
            tokio::pin!(task);
            let reply = loop {
                tokio::select! {
                    biased;
                    Some(hint) = rx.recv() => hints.write_hint(hint).await?,
                    reply = &mut task => break reply,
                }
            };
            while let Ok(hint) = rx.try_recv() {
                hints.write_hint(hint).await?;
            }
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
        let (done, mut flushed) = oneshot::channel();
        let abort = active.abort.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = &mut flushed => {},
                _ = op.revoked() => { let _ = abort.try_send(()); let _ = flushed.await; },
            }
        });
        reply = reply.map(|body| Sending(body, active, Some(done)).boxed_unsync());
    }
    Ok(reply)
}

pub(super) async fn serve<T>(io: T, connection: Arc<Connection>)
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (read, write) = tokio::io::split(io);
    let hints = Writer::new(write);
    let io = tokio::io::join(read, hints.clone());
    let framing = Framing::default();
    let flush = Flush::default();
    let wire = Wire {
        io,
        framing: Some(framing.clone()),
        flush: flush.clone(),
    };
    let (abort, mut cancelled) = mpsc::channel(1);
    let active = Current {
        pending: Arc::default(),
        abort,
    };
    let pending = active.pending.clone();
    let svc = service_fn(move |req| {
        handle(
            req,
            connection.clone(),
            framing.clone(),
            active.clone(),
            hints.clone(),
        )
    });
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .max_headers(100)
        .max_buf_size(64 * 1024);
    let task = builder
        .serve_connection(TokioIo::new(wire), svc)
        .with_upgrades();
    tokio::pin!(task);
    let drive = std::future::poll_fn(|cx| {
        flush.begin();
        let result = task.as_mut().poll(cx);
        if flush.complete() {
            pending.lock().expect("flush queue").clear();
        }
        result
    });
    tokio::select! {
        biased;
        _ = cancelled.recv() => {},
        _ = drive => {},
    }
}
