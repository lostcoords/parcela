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
use tokio::time::timeout;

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
    let handler = service_fn(move |request| {
        let control = control.clone();
        let peer = owner.clone();
        async move {
            // HTTP/2 can run a request on a separate executor task.
            let mut reply = tokio::select! {
                biased;
                _ = peer.revoked() => denied(StatusCode::FORBIDDEN),
                reply = handle(&peer, request, control.as_ref()) => reply,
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
            let _ = http2::Builder::new(TokioExecutor::new())
                .max_concurrent_streams(8)
                .max_header_list_size(32 * 1024)
                .max_send_buf_size(64 * 1024)
                .serve_connection(io, handler)
                .await;
        } else {
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(5))
                .keep_alive(false)
                .max_headers(80)
                .max_buf_size(32 * 1024)
                .serve_connection(io, handler)
                .await;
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

async fn handle<H, T>(peer: &Reviewer, request: Request<Incoming>, control: &H) -> Response<Bytes>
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
    let Ok(Ok(body)) = timeout(
        Duration::from_secs(5),
        Limited::new(body, 64 * 1024).collect(),
    )
    .await
    else {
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
