//! Stream a request to the current generation. No client-selected upstream,
//! connection pooling across runs, buffering of whole bodies, or write retries.
use super::{
    lease::{Reservation, Route},
    policy,
};
use http_body_util::{BodyExt, Empty, combinators::UnsyncBoxBody};
use hyper::{
    Request, Response, StatusCode, Version,
    body::{Body, Bytes, Frame, Incoming, SizeHint},
    client::conn::http1,
    upgrade,
};
use hyper_util::rt::TokioIo;
use std::{
    convert::Infallible,
    io,
    net::IpAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{net::TcpStream, time::timeout};

type Reply = Response<UnsyncBoxBody<Bytes, io::Error>>;
type FramePoll = Poll<Option<io::Result<Frame<Bytes>>>>;

// Cancellation follows the individual request body/response stream. Aborting
// the TLS connection here would also kill unrelated multiplexed streams.
struct Stream {
    body: Incoming,
    revoked: Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl Stream {
    fn new(body: Incoming, route: Route) -> Self {
        Self {
            body,
            revoked: Box::pin(route.revoked()),
        }
    }
}

impl Body for Stream {
    type Data = Bytes;
    type Error = io::Error;
    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> FramePoll {
        if self.revoked.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Some(Err(io::Error::other("route withdrawn"))));
        }
        match Pin::new(&mut self.body).poll_frame(cx) {
            // No unfiltered trailers on either side of the proxy.
            Poll::Ready(Some(Ok(frame))) if frame.is_trailers() => Poll::Ready(None),
            frame => frame.map(|f| f.map(|r| r.map_err(io::Error::other))),
        }
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

fn error(code: StatusCode) -> Reply {
    let mut response = Response::new(Empty::new().map_err(|never| match never {}).boxed_unsync());
    *response.status_mut() = code;
    response.headers_mut().insert(
        hyper::header::CACHE_CONTROL,
        hyper::header::HeaderValue::from_static("no-store"),
    );
    response
}

pub(super) async fn handle(
    mut req: Request<Incoming>,
    name: String,
    port: u16,
    peer: IpAddr,
    reservation: Arc<Reservation>,
    permit: Arc<tokio::sync::OwnedSemaphorePermit>,
) -> Result<Reply, Infallible> {
    if let Err(code) = policy::authorize(&req, &name, port) {
        return Ok(error(code));
    }
    let Some(route) = reservation.current() else {
        return Ok(error(StatusCode::SERVICE_UNAVAILABLE));
    };
    let authority = if port == 443 {
        name
    } else {
        format!("{name}:{port}")
    };
    let websocket = policy::websocket(&req);
    let front = websocket.then(|| upgrade::on(&mut req));
    policy::prepare_request(req.headers_mut(), &authority, peer, websocket);
    let Some(target) = req.uri().path_and_query().cloned() else {
        return Ok(error(StatusCode::BAD_REQUEST));
    };
    *req.uri_mut() = target.into();
    *req.version_mut() = Version::HTTP_11;
    let request = req.map(|body| Stream::new(body, route.clone()));
    let result = tokio::select! {
        biased;
        _ = route.clone().revoked() => return Ok(error(StatusCode::SERVICE_UNAVAILABLE)),
        result = send(request, route.clone()) => result,
    };
    // The upstream connection driver also observes revocation. It can close
    // between the two polls above, making Hyper report a transport failure.
    // Check the original lease before sending any result, even a 101.
    if !route.active() {
        return Ok(error(StatusCode::SERVICE_UNAVAILABLE));
    }
    let mut response = match result {
        Ok(response) => response,
        Err(code) => return Ok(error(code)),
    };
    let switching = response.status() == StatusCode::SWITCHING_PROTOCOLS;
    if switching {
        let Some(front) = front.filter(|_| policy::websocket_response(response.headers())) else {
            return Ok(error(StatusCode::BAD_GATEWAY));
        };
        let backend = upgrade::on(&mut response);
        let lifetime = route.clone();
        tokio::spawn(async move {
            // An upgrade outlives Hyper's connection future and still counts
            // against the listener's open connection budget.
            let _permit = permit;
            tokio::select! {
                biased;
                _=lifetime.revoked()=>{},
                _=async {
                    if let Ok((client,app))=tokio::try_join!(front,backend) {
                        let _=tokio::io::copy_bidirectional(&mut TokioIo::new(client), &mut TokioIo::new(app)).await;
                    }
                }=>{}
            }
        });
    }
    policy::prepare_response(response.headers_mut(), switching);
    Ok(response.map(|body| Stream::new(body, route).boxed_unsync()))
}

async fn send(req: Request<Stream>, route: Route) -> Result<Response<Incoming>, StatusCode> {
    let stream = timeout(Duration::from_secs(3), TcpStream::connect(route.address))
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let (mut sender, conn) = http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    tokio::spawn(async move {
        tokio::select! {
            _=route.revoked()=>{},
            _=conn.with_upgrades()=>{}
        }
    });
    timeout(Duration::from_secs(60), sender.send_request(req))
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
        .map_err(|_| StatusCode::BAD_GATEWAY)
}
