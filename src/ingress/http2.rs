//! Explicit HTTP/2 stream ownership. Waiting on flow control must not keep
//! a revoked upstream alive or prevent RST_STREAM on an idle response.
use super::{
    forward::{self, Connection, FramePoll, Payload},
    lease::Operation,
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
    sync::Arc,
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::mpsc,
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

async fn serve_stream(
    req: Request<RecvStream>,
    mut respond: SendResponse<Bytes>,
    conn: Arc<Connection>,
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
            Some(hint) = hints.recv() => if respond.send_informational(hint).is_err() { return },
            reply = &mut task => break reply,
        }
    };
    while let Ok(hint) = hints.try_recv() {
        if respond.send_informational(hint).is_err() {
            return;
        }
    }
    let op = reply.extensions_mut().remove::<Arc<Operation>>();
    if op.as_ref().is_some_and(|op| !op.active()) {
        reply = forward::empty(StatusCode::SERVICE_UNAVAILABLE);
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
    let Ok(mut out) = respond.send_response(Response::from_parts(parts, ()), finished) else {
        return;
    };
    if finished {
        return;
    }
    let reason = if let Some(op) = op {
        tokio::select! {
            biased;
            _ = op.revoked() => Err(Reason::CANCEL),
            r = write_body(body, &mut out) => r,
        }
    } else {
        write_body(body, &mut out).await
    };
    if let Err(reason) = reason {
        out.send_reset(reason);
    }
}

pub(super) async fn serve<T: AsyncRead + AsyncWrite + Unpin>(io: T, conn: Arc<Connection>) {
    let mut builder = Builder::new();
    builder
        .max_concurrent_streams(64)
        .max_header_list_size(64 * 1024)
        .max_send_buffer_size(64 * 1024)
        .max_pending_accept_reset_streams(16);
    let Ok(Ok(mut session)) = timeout(Duration::from_secs(5), builder.handshake(io)).await else {
        return;
    };
    let mut tasks = JoinSet::new();
    while let Some(Ok((req, respond))) = session.accept().await {
        while tasks.try_join_next().is_some() {}
        tasks.spawn(serve_stream(req, respond, conn.clone()));
    }
}
