//! The review callback receives a verified browser and one bounded HTTP
//! request. It cannot select the listener, the peer or a forwarding target.
use super::{Listener, Reviewer};
use crate::ingress::{Channel, policy, tailnet::Evidence};
use anyhow::Result;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{self, HeaderValue},
    server::conn::{http1, http2},
    service::service_fn,
};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use std::{convert::Infallible, os::unix::net::UnixStream, pin::Pin, sync::Arc, time::Duration};
use tokio::{sync::watch, time::timeout};

const IDLE: Duration = Duration::from_secs(5);
const STREAMS: u32 = 8;

// Control replies are finite and already in memory. Only a complete
// request being handled can pause the deadline. Partial headers, PINGs
// and blocked writes cannot keep a connection permit indefinitely.
struct Handling(watch::Sender<u32>);

impl Drop for Handling {
    fn drop(&mut self) {
        self.0.send_modify(|active| *active -= 1);
    }
}

async fn idle(mut activity: watch::Receiver<u32>) {
    while activity.wait_for(|n| *n == 0).await.is_ok() {
        if timeout(IDLE, activity.changed()).await.is_err() {
            return;
        }
    }
}

pub(in crate::ingress::tailnet) type Control =
    Box<dyn FnOnce(Reviewer, Channel, bool) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

impl Listener {
    /// Only the trusted device adapter can provide the two site handlers.
    /// Dashboard-only capacity and Service streams cannot reach reviews.
    pub fn accept_device_with_reviews<F, R, H, T>(
        &self,
        tls: UnixStream,
        evidence: Evidence,
        dashboard: F,
        review: H,
    ) -> Result<impl Future<Output = ()> + Send + 'static + use<F, R, H, T>>
    where
        F: FnOnce(Channel, bool) -> R + Send + 'static,
        R: Future<Output = ()> + Send + 'static,
        H: Fn(Reviewer, Request<Bytes>) -> T + Send + Sync + 'static,
        T: Future<Output = Response<Bytes>> + Send + 'static,
    {
        let serve: Control =
            Box::new(move |peer, stream, h2| Box::pin(serve(peer, stream, h2, review)));
        self.device_stream(tls, evidence, dashboard, Some(serve))
    }
}

async fn serve<H, T>(peer: Reviewer, stream: Channel, h2: bool, review: H)
where
    H: Fn(Reviewer, Request<Bytes>) -> T + Send + Sync + 'static,
    T: Future<Output = Response<Bytes>> + Send + 'static,
{
    let control = Arc::new(review);
    let owner = peer.clone();
    let (active, activity) = watch::channel(0);
    let handler = service_fn(move |request| {
        let control = control.clone();
        let peer = owner.clone();
        let active = active.clone();
        async move {
            // HTTP/2 can run a request on a separate executor task.
            let mut reply = tokio::select! {
                biased;
                _ = peer.revoked() => denied(StatusCode::FORBIDDEN),
                reply = handle(&peer, request, control.as_ref(), active) => reply,
            };
            reply.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            Ok::<_, Infallible>(reply.map(Full::new))
        }
    });
    let connection = async move {
        let io = TokioIo::new(stream);
        if h2 {
            let session = http2::Builder::new(TokioExecutor::new())
                .timer(TokioTimer::new())
                .keep_alive_interval(Duration::from_secs(10))
                .keep_alive_timeout(IDLE)
                .max_concurrent_streams(STREAMS)
                .max_pending_accept_reset_streams(STREAMS as usize)
                .max_header_list_size(32 * 1024)
                .max_send_buf_size(64 * 1024)
                .serve_connection(io, handler);
            tokio::pin!(session);
            tokio::select! {
                _ = &mut session => {},
                _ = idle(activity) => {
                    session.as_mut().graceful_shutdown();
                    let _ = timeout(Duration::from_millis(250), session).await;
                }
            }
        } else {
            let session = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(IDLE)
                .keep_alive(false)
                .max_headers(80)
                .max_buf_size(32 * 1024)
                .serve_connection(io, handler);
            tokio::select! {
                _ = session => {},
                _ = idle(activity) => {},
            }
        }
    };
    tokio::select! {
        biased;
        _ = peer.revoked() => {},
        _ = connection => {},
    }
}

fn denied(status: StatusCode) -> Response<Bytes> {
    let mut reply = Response::new(Bytes::new());
    *reply.status_mut() = status;
    reply
}

async fn handle<H, T>(
    peer: &Reviewer,
    request: Request<Incoming>,
    control: &H,
    active: watch::Sender<u32>,
) -> Response<Bytes>
where
    H: Fn(Reviewer, Request<Bytes>) -> T,
    T: Future<Output = Response<Bytes>>,
{
    let Some(name) = policy::Sni::private(peer.control().into()) else {
        return denied(StatusCode::MISDIRECTED_REQUEST);
    };
    if let Err(status) = policy::authorize(&request, &name, 443) {
        return denied(status);
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    if !matches!(parts.method, Method::GET | Method::POST)
        || headers.contains_key(header::UPGRADE)
        || headers.contains_key(header::EXPECT)
        || headers.contains_key(header::TRANSFER_ENCODING)
        || headers.contains_key(header::TRAILER)
    {
        return denied(StatusCode::BAD_REQUEST);
    }
    if parts.method == Method::POST {
        let mut origins = headers.get_all(header::ORIGIN).iter();
        let expected = format!("https://{}", peer.control());
        if origins.next().is_none_or(|v| v != expected.as_str()) || origins.next().is_some() {
            return denied(StatusCode::FORBIDDEN);
        }
    }
    // Keep room on a reused HTTP/2 connection as well as across new
    // connections. The controller still verifies the session and action.
    let cancellation = parts.method == Method::POST
        && parts.uri.query().is_none()
        && matches!(parts.uri.path(), "/stop" | "/logout");
    if !active.send_if_modified(|n| {
        if !cancellation && (peer.cancellation_only || *n >= STREAMS - 2) {
            return false;
        }
        *n += 1;
        true
    }) {
        return denied(StatusCode::TOO_MANY_REQUESTS);
    }
    let _handling = Handling(active);
    let Ok(Ok(body)) = timeout(IDLE, Limited::new(body, 64 * 1024).collect()).await else {
        return denied(StatusCode::PAYLOAD_TOO_LARGE);
    };
    if body.trailers().is_some() || !peer.active() {
        return denied(StatusCode::FORBIDDEN);
    }
    let body = body.to_bytes();
    if parts.method == Method::GET && !body.is_empty() {
        return denied(StatusCode::BAD_REQUEST);
    }
    control(peer.clone(), Request::from_parts(parts, body)).await
}
