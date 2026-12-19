//! Explicit HTTP/2 stream ownership. Waiting on flow control must not keep
//! a revoked upstream alive or prevent RST_STREAM on an idle response.
use super::{
    forward::{self, Connection, FramePoll, Interim, Payload},
    lease::Operation,
    output::{Flush, Wire},
};
use h2::{
    Reason, RecvStream, SendStream,
    server::{Builder, SendResponse},
};
use http_body_util::BodyExt;
use hyper::{
    Request, Response, StatusCode, Version,
    body::{Body, Bytes, Frame},
    header,
};
use std::{
    future::poll_fn,
    io,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, oneshot},
    task::JoinSet,
    time::timeout,
};

struct Upload(RecvStream);

impl Body for Upload {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> FramePoll {
        match ready!(self.0.poll_data(cx)) {
            Some(Ok(data)) => {
                if let Err(e) = self.0.flow_control().release_capacity(data.len()) {
                    return Poll::Ready(Some(Err(io::Error::other(e))));
                }
                Poll::Ready(Some(Ok(Frame::data(data))))
            }
            Some(Err(e)) => Poll::Ready(Some(Err(io::Error::other(e)))),
            None => Poll::Ready(match ready!(self.0.poll_trailers(cx)) {
                Ok(headers) => headers.map(|h| Ok(Frame::trailers(h))),
                Err(e) => Some(Err(io::Error::other(e))),
            }),
        }
    }

    fn is_end_stream(&self) -> bool {
        self.0.is_end_stream()
    }
}

async fn write_body(mut body: Payload, out: &mut SendStream<Bytes>) -> Result<(), Reason> {
    loop {
        let frame = tokio::select! {
            biased;
            _ = poll_fn(|cx| out.poll_reset(cx)) => return Err(Reason::CANCEL),
            f = body.frame() => f,
        };
        let Some(frame) = frame else { break };
        let frame = frame.map_err(|_| Reason::INTERNAL_ERROR)?;
        match frame.into_data() {
            Ok(mut data) => {
                while !data.is_empty() {
                    out.reserve_capacity(data.len());
                    let available = poll_fn(|cx| out.poll_capacity(cx))
                        .await
                        .ok_or(Reason::CANCEL)?
                        .map_err(|_| Reason::CANCEL)?;
                    let chunk = data.split_to(data.len().min(available));
                    out.send_data(chunk, false).map_err(|_| Reason::CANCEL)?;
                }
            }
            Err(frame) => {
                if let Ok(headers) = frame.into_trailers() {
                    return out.send_trailers(headers).map_err(|_| Reason::CANCEL);
                }
            }
        }
    }
    out.send_data(Bytes::new(), true)
        .map_err(|_| Reason::CANCEL)
}

type Completions = mpsc::Sender<oneshot::Sender<()>>;

// Submit the completion marker *after* the final DATA or RST_STREAM.
// The driver only releases these markers following a successful transport
// flush in a subsequent poll. A stream blocked on credit never reaches here.
async fn flushed(completions: &Completions) {
    let (tx, rx) = oneshot::channel();
    if completions.send(tx).await.is_ok() {
        let _ = rx.await;
    }
}

// Check each 1xx at submission. h2 cannot retract an accepted hint without
// resetting the stream, which would prevent a pre-final withdrawal's 503.
// The reset guard below takes over when final headers are queued.
fn send_interim(respond: &mut SendResponse<Bytes>, hint: Interim) -> Result<(), h2::Error> {
    if hint.op.active() {
        respond.send_informational(hint.response)?;
    }
    Ok(())
}

// The connection and the stream task can wake in either order. Retain the
// reset handle for exactly as long as the stream task owns its operation.
#[derive(Default)]
struct ResponseGuard(Mutex<Option<(Arc<Operation>, SendResponse<Bytes>)>>);

impl ResponseGuard {
    fn send(
        &self,
        mut respond: SendResponse<Bytes>,
        response: Response<()>,
        finished: bool,
        op: Option<&Arc<Operation>>,
    ) -> Result<SendStream<Bytes>, h2::Error> {
        let mut active = self.0.lock().expect("HTTP/2 stream");
        let out = respond.send_response(response, finished)?;
        if let Some(op) = op {
            *active = Some((op.clone(), respond));
        }
        Ok(out)
    }

    fn reset_if(&self, reason: Reason, check: impl FnOnce(&Operation) -> bool) {
        let mut active = self.0.lock().expect("HTTP/2 stream");
        if let Some((_, mut respond)) = active.take_if(|(op, _)| check(op)) {
            respond.send_reset(reason);
        }
    }
}

async fn serve_stream(
    req: Request<RecvStream>,
    mut respond: SendResponse<Bytes>,
    conn: Arc<Connection>,
    completions: Completions,
    guard: Arc<ResponseGuard>,
) {
    let head = req.method() == hyper::Method::HEAD;
    let (tx, mut hints) = mpsc::channel(4);
    let request = req.map(|body| Upload(body).boxed_unsync());
    let task = forward::handle(request, conn, Some(tx));
    tokio::pin!(task);
    let mut reply = loop {
        tokio::select! {
            biased;
            _ = poll_fn(|cx| respond.poll_reset(cx)) => return,
            Some(hint) = hints.recv() => if send_interim(&mut respond, hint).is_err() { return },
            reply = &mut task => break reply,
        }
    };
    while let Ok(hint) = hints.try_recv() {
        if send_interim(&mut respond, hint).is_err() {
            return;
        }
    }
    let mut op = reply.extensions_mut().remove::<Arc<Operation>>();
    if op.as_ref().is_some_and(|op| !op.active()) {
        // The local 503 must survive cancellation of the upstream reply.
        reply = forward::empty(StatusCode::SERVICE_UNAVAILABLE);
        op = None;
    }
    *reply.version_mut() = Version::HTTP_2;
    let finished = head
        || reply.body().is_end_stream()
        || matches!(
            reply.status(),
            StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED
        );
    let (mut parts, body) = reply.into_parts();
    // HTTP/2 carries trailing fields in their own HEADERS block.
    parts.headers.remove(header::TRANSFER_ENCODING);
    let Ok(mut out) = guard.send(
        respond,
        Response::from_parts(parts, ()),
        finished,
        op.as_ref(),
    ) else {
        return;
    };
    if let Some(op) = op {
        let result = tokio::select! {
            biased;
            _ = op.revoked() => Err(Reason::CANCEL),
            result = async {
                if !finished { write_body(body, &mut out).await?; }
                flushed(&completions).await;
                Ok(())
            } => result,
        };
        if let Err(reason) = result {
            guard.reset_if(reason, |_| true);
            flushed(&completions).await;
        }
        drop(op);
    } else if !finished && let Err(reason) = write_body(body, &mut out).await {
        out.send_reset(reason);
    }
}

pub(super) async fn serve<T: AsyncRead + AsyncWrite + Unpin>(io: T, conn: Arc<Connection>) {
    let flush = Flush::default();
    let io = Wire {
        io,
        framing: None,
        flush: flush.clone(),
    };
    let mut builder = Builder::new();
    builder
        .max_concurrent_streams(64)
        .max_header_list_size(64 * 1024)
        .max_send_buffer_size(64 * 1024)
        .max_pending_accept_reset_streams(16);
    let Ok(Ok(mut session)) = timeout(Duration::from_secs(5), builder.handshake(io)).await else {
        return;
    };
    // A peer in the middle of a header block cannot interleave a PING
    // acknowledgement. Bound a partial frame without imposing a timeout
    // on an otherwise healthy idle SSE or long-running application request.
    let Some(mut pings) = session.ping_pong() else {
        return;
    };
    let progress = async {
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            if !matches!(
                timeout(Duration::from_secs(5), pings.ping(h2::Ping::opaque())).await,
                Ok(Ok(_))
            ) {
                return;
            }
        }
    };
    tokio::pin!(progress);
    let mut tasks = JoinSet::new();
    let mut guards = Vec::<Weak<ResponseGuard>>::new();
    let (tx, mut rx) = mpsc::channel(64);
    let mut pending = Vec::new();
    loop {
        let accept = poll_fn(|cx| {
            while let Poll::Ready(Some(waiter)) = rx.poll_recv(cx) {
                pending.push(waiter);
            }
            // h2 can discard frames still queued on an individual stream.
            // Once poll_accept hands them to the connection codec or the
            // transport, a stream reset cannot recall those bytes.
            guards.retain(|weak| {
                let Some(guard) = weak.upgrade() else {
                    return false;
                };
                guard.reset_if(Reason::CANCEL, |op| !op.active());
                true
            });
            flush.begin();
            let result = session.poll_accept(cx);
            if flush.complete() {
                pending.clear();
            }
            result
        });
        let accepted = tokio::select! {
            _ = &mut progress => break,
            accepted = accept => accepted,
        };
        let Some(Ok((req, respond))) = accepted else {
            break;
        };
        while tasks.try_join_next().is_some() {}
        let guard = Arc::new(ResponseGuard::default());
        guards.push(Arc::downgrade(&guard));
        tasks.spawn(serve_stream(req, respond, conn.clone(), tx.clone(), guard));
    }
}

#[cfg(test)]
mod tests;
