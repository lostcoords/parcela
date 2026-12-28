//! Shared HTTP policy for both downstream protocols.
mod pool;
use super::{
    Grants,
    lease::{Operation, Reservation},
    policy,
};
use http_body_util::{BodyExt, Empty, Full, combinators::UnsyncBoxBody};
use hyper::{
    Method, Request, Response, StatusCode, Version,
    body::{Body, Bytes, Frame, Incoming, SizeHint},
    header::{self, HeaderValue},
    upgrade,
};
use hyper_util::rt::TokioIo;
use pool::Upstream;
use std::{
    io,
    net::IpAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, mpsc, oneshot},
    time::timeout,
};

pub(super) type Payload = UnsyncBoxBody<Bytes, io::Error>;
pub(super) type Reply = Response<Payload>;
pub(super) type FramePoll = Poll<Option<io::Result<Frame<Bytes>>>>;

// A queued informational response belongs to the original admission, even
// if the forwarding future has since completed or the route was replaced.
pub(super) struct Interim {
    pub op: Arc<Operation>,
    pub response: Response<()>,
}

pub(super) struct Connection {
    pub name: policy::Sni,
    pub port: u16,
    pub peer: IpAddr,
    pub identity: String,
    pub dashboard: Option<Arc<super::Dashboard>>,
    pub reservation: Arc<Reservation>,
    pub pool: pool::Pool,
    pub streams: Arc<super::quota::Quota>,
    pub _permits: Vec<OwnedSemaphorePermit>,
    pub header_deadline: Duration,
}

/// Signal the end of upload independently of receiving response headers.
/// Dropping a request or response closes its backend driver as well.
struct Upload {
    op: Arc<Operation>,
    body: Payload,
    sent: Option<oneshot::Sender<()>>,
}

impl Body for Upload {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> FramePoll {
        if !self.op.active() {
            return Poll::Ready(Some(Err(io::ErrorKind::ConnectionAborted.into())));
        }
        let poll = Pin::new(&mut self.body).poll_frame(cx);
        if poll.is_ready() && (matches!(poll, Poll::Ready(None)) || self.body.is_end_stream()) {
            self.sent.take();
        }
        filter_trailers(poll)
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

struct Download {
    op: Arc<Operation>,
    body: Incoming,
    driver: Option<Upstream>,
}

impl Drop for Download {
    fn drop(&mut self) {
        if self.body.is_end_stream()
            && let Some(upstream) = self.driver.take()
        {
            upstream.release(&self.op.route);
        }
    }
}

impl Body for Download {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> FramePoll {
        if !self.op.active() {
            return Poll::Ready(Some(Err(io::ErrorKind::ConnectionAborted.into())));
        }
        let poll = Pin::new(&mut self.body).poll_frame(cx);
        filter_trailers(poll.map(|f| f.map(|r| r.map_err(io::Error::other))))
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

fn filter_trailers(mut frame: FramePoll) -> FramePoll {
    if let Poll::Ready(Some(Ok(frame))) = &mut frame
        && let Some(headers) = frame.trailers_mut()
    {
        policy::filter_trailers(headers);
    }
    frame
}

pub(super) fn empty(code: StatusCode) -> Reply {
    let mut response = Response::new(Empty::new().map_err(|never| match never {}).boxed_unsync());
    *response.status_mut() = code;
    private(&mut response);
    response
}

fn private(response: &mut Reply) {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response.headers_mut().remove("cdn-cache-control");
    response.headers_mut().remove("surrogate-control");
}

fn unavailable(req: &Request<Payload>, conn: &Connection) -> Reply {
    let mut response = empty(StatusCode::SERVICE_UNAVAILABLE);
    let Some(dashboard) = &conn.dashboard else {
        return response;
    };
    // The original tab keeps its full URL. No redirect or script copies an
    // app URL, even its path, into the control origin.
    if req.method() != Method::GET
        || req.uri().path().starts_with("/_parcela/")
        || req
            .headers()
            .get("sec-fetch-mode")
            .is_none_or(|m| m != "navigate")
        || req
            .headers()
            .get("sec-fetch-dest")
            .is_none_or(|d| d != "document")
    {
        return response;
    }
    let link=dashboard.live().map(|host|{
        let port=if conn.port==443{String::new()}else{format!(":{}",conn.port)};
        // Only validated, administrator-allocated DNS names enter HTML.
        format!(r#"<p><a href="https://{host}{port}/" target="_blank" rel="noopener noreferrer">Open your dashboard</a></p>"#)
    }).unwrap_or_default();
    let body = format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta name="color-scheme" content="light dark"><title>Application offline · Parcela</title><main><h1>Application offline</h1><p>Run <code>parcela ui</code> in your terminal to sign in. Review the checkout and start the application there.</p>{link}<p>Reload this tab when the application is ready.</p></main></html>"#
    );
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    *response.body_mut() = Full::new(Bytes::from(body))
        .map_err(|never| match never {})
        .boxed_unsync();
    response
}

pub(super) async fn handle(
    mut req: Request<Payload>,
    conn: Arc<Connection>,
    interim: Option<mpsc::Sender<Interim>>,
) -> Reply {
    let started = super::elapsed().ok();
    if let Err(code) = policy::authorize(&req, &conn.name, conn.port) {
        return empty(code);
    }
    if let Some(shortcut) = &conn.reservation.shortcut {
        let Some(_permit) = conn.streams.take() else {
            return empty(StatusCode::SERVICE_UNAVAILABLE);
        };
        return shortcut.handle(req, conn.port).await;
    }
    #[cfg(feature = "private-ingress")]
    if let Some(redirect) = &conn.reservation.app_redirect {
        if !matches!(*req.method(), Method::GET | Method::HEAD) {
            return empty(StatusCode::METHOD_NOT_ALLOWED);
        }
        let Some(_permit) = conn.streams.take() else {
            return empty(StatusCode::SERVICE_UNAVAILABLE);
        };
        let Some(location) = redirect.location(req.uri()) else {
            return empty(StatusCode::SERVICE_UNAVAILABLE);
        };
        let mut reply = empty(StatusCode::TEMPORARY_REDIRECT);
        reply.headers_mut().insert(header::LOCATION, location);
        reply.headers_mut().insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
        return reply;
    }
    let Some(route) = conn.reservation.current() else {
        return unavailable(&req, &conn);
    };
    if let Some(grants) = &route.grants {
        if grants.is_preview() {
            if let Some(reply) = grants.preview_request(&mut req, &conn, &route).await {
                return reply;
            }
        } else if let Some(response) =
            grants.consent(&req, &conn.identity, conn.name.as_str(), conn.port)
        {
            return response;
        }
    }
    let op = match route.enter(req.headers(), &conn.identity, conn.streams.clone()) {
        Ok(op) => op,
        Err(code) => return empty(code),
    };
    let shared = op.route.grants.is_some();
    let dashboard = op.route.dashboard;
    if !op.route.grants.as_ref().is_some_and(Grants::is_preview)
        && req.uri().path().starts_with("/_parcela/")
    {
        let lan = op.route.grants.as_ref().is_some_and(Grants::lan_app);
        if (!shared || lan)
            && req.method() == Method::HEAD
            && req.uri().path() == "/_parcela/unavailable"
        {
            return empty(StatusCode::NO_CONTENT);
        }
        if !lan {
            return empty(StatusCode::NOT_FOUND);
        }
    }
    let authority = if conn.port == 443 {
        conn.name.as_str().to_owned()
    } else {
        format!("{}:{}", conn.name.as_str(), conn.port)
    };
    if let Some(expect) = req.headers().get(header::EXPECT) {
        if !expect.as_bytes().eq_ignore_ascii_case(b"100-continue") {
            return empty(StatusCode::EXPECTATION_FAILED);
        }
        if let Some(tx) = &interim
            && !req.body().is_end_stream()
        {
            let mut response = Response::new(());
            *response.status_mut() = StatusCode::CONTINUE;
            let reply = Interim {
                op: op.clone(),
                response,
            };
            if tx.try_send(reply).is_err() {
                return empty(StatusCode::SERVICE_UNAVAILABLE);
            }
        }
        // Hyper handles 100 locally on HTTP/1 body read. Do not make the
        // backend and the caller wait for each other through the proxy.
        req.headers_mut().remove(header::EXPECT);
    }
    let websocket = policy::websocket(&req);
    if websocket && dashboard {
        return empty(StatusCode::FORBIDDEN);
    }
    if dashboard {
        policy::dashboard_credentials(&mut req);
    }
    let front = websocket.then(|| (upgrade::on(&mut req), policy::Upgrade::offer(req.headers())));
    let trailers = req.version() == Version::HTTP_2 || policy::wants_trailers(req.headers());
    policy::prepare_request(
        req.headers_mut(),
        &authority,
        conn.peer,
        websocket,
        dashboard,
    );
    if req.version() == Version::HTTP_2
        && !req.body().is_end_stream()
        && !req.headers().contains_key(header::CONTENT_LENGTH)
        && !req.headers().contains_key(header::TRAILER)
    {
        // HTTP/2 trailers can arrive without prior declaration. Hyper's HTTP/1
        // client needs a finite declaration before it can forward any of them.
        req.headers_mut().insert(
            header::TRAILER,
            HeaderValue::from_static(
                "content-digest, repr-digest, digest, server-timing, grpc-status, grpc-message",
            ),
        );
    }
    // GET and HEAD may have an incoming body even without Content-Length.
    // Hyper's HTTP/1 client otherwise infers zero length for those methods.
    if !req.body().is_end_stream() && !req.headers().contains_key(header::CONTENT_LENGTH) {
        req.headers_mut().insert(
            header::TRANSFER_ENCODING,
            HeaderValue::from_static("chunked"),
        );
    }
    if trailers && !websocket {
        req.headers_mut()
            .insert(header::TE, HeaderValue::from_static("trailers"));
        req.headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("TE"));
    }
    let Some(target) = req.uri().path_and_query().cloned() else {
        return empty(StatusCode::BAD_REQUEST);
    };
    *req.uri_mut() = target.into();
    *req.version_mut() = Version::HTTP_11;
    let result = tokio::select! {
        biased;
        _ = op.revoked() => return empty(StatusCode::SERVICE_UNAVAILABLE),
        result = send(req, op.clone(), &conn, interim, started) => result,
    };
    // The driver may exit between the two polls above. Never report 502
    // or return a successful 101 for an already withdrawn operation.
    if !op.active() {
        return empty(StatusCode::SERVICE_UNAVAILABLE);
    }
    let (mut response, driver) = match result {
        Ok(result) => result,
        Err(code) => return empty(code),
    };
    if let Some(browser) = &op.browser {
        browser.observe(response.status());
    }
    let switching = response.status() == StatusCode::SWITCHING_PROTOCOLS;
    let mut reply = if switching {
        let Some((front, _)) = front.filter(|(_, offer)| offer.accepts(response.headers())) else {
            return empty(StatusCode::BAD_GATEWAY);
        };
        let backend = upgrade::on(&mut response);
        let lifetime = op.clone();
        tokio::spawn(async move {
            // An upgrade outlives the HTTP/1 server task. Retain its account
            // and connection permits until both sides have closed.
            let _conn = conn;
            let _driver = driver;
            tokio::select! {
                biased;
                _ = lifetime.revoked() => {},
                _ = async {
                    if let Ok((client, app)) = tokio::try_join!(front, backend)
                        && lifetime.active() {
                        let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(client), &mut TokioIo::new(app)).await;
                    }
                } => {}
            }
        });
        response.map(|_| Empty::new().map_err(|never| match never {}).boxed_unsync())
    } else {
        response.map(|body| {
            Download {
                op: op.clone(),
                body,
                driver: Some(driver),
            }
            .boxed_unsync()
        })
    };
    policy::prepare_response(reply.headers_mut(), switching, dashboard);
    if op.route.grants.as_ref().is_some_and(Grants::is_preview) {
        // Browser connection policy belongs to the private edge. Never
        // let a guest advertise another transport for this origin.
        reply.headers_mut().remove("alt-svc");
    }
    if !trailers {
        reply.headers_mut().remove(header::TRAILER);
    }
    if shared || dashboard {
        private(&mut reply);
    }
    reply.extensions_mut().insert(op);
    reply
}

async fn send(
    mut req: Request<Payload>,
    op: Arc<Operation>,
    conn: &Connection,
    interim: Option<mpsc::Sender<Interim>>,
    started: Option<Duration>,
) -> Result<(Response<Incoming>, Upstream), StatusCode> {
    let deadline = conn.header_deadline;
    let started = started.filter(|_| !req.headers().contains_key(header::UPGRADE));
    let reusable = started.is_some()
        && !op.route.dashboard
        && op.route.grants.is_none()
        && matches!(*req.method(), Method::GET | Method::HEAD)
        && req.body().is_end_stream();
    let mut upstream = timeout(
        Duration::from_secs(3),
        Upstream::checkout(conn, &op, reusable, started),
    )
    .await
    .map_err(|_| StatusCode::GATEWAY_TIMEOUT)??;
    if !op.active() {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    if let Some(interim) = interim {
        let op = op.clone();
        let hints = std::sync::atomic::AtomicU8::new(0);
        hyper::ext::on_informational(&mut req, move |response| {
            if response.status() != StatusCode::EARLY_HINTS {
                return;
            }
            #[allow(deprecated, reason = "try_update is unavailable on Rust 1.89")]
            if hints
                .fetch_update(
                    std::sync::atomic::Ordering::Relaxed,
                    std::sync::atomic::Ordering::Relaxed,
                    |count| (count < 4).then_some(count + 1),
                )
                .is_err()
            {
                return;
            }
            let mut hint = Response::new(());
            *hint.status_mut() = response.status();
            let mut remaining = 4096;
            for link in response.headers().get_all(header::LINK) {
                if link.len() + 8 > remaining {
                    return;
                }
                remaining -= link.len() + 8;
                hint.headers_mut().append(header::LINK, link.clone());
            }
            // Hints are optional. Never delay the actual response behind them.
            let _ = interim.try_send(Interim {
                op: op.clone(),
                response: hint,
            });
        });
    }
    let (sent, complete) = oneshot::channel();
    let request = req.map(|body| {
        let sent = (!body.is_end_stream()).then_some(sent);
        Upload { op, body, sent }
    });
    let request = upstream.sender.send_request(request);
    tokio::pin!(request);
    let response = tokio::select! {
        response = &mut request => response,
        _ = complete => timeout(deadline, request).await.map_err(|_| StatusCode::GATEWAY_TIMEOUT)?,
    };
    response
        .map(|response| (response, upstream))
        .map_err(|_| StatusCode::BAD_GATEWAY)
}
