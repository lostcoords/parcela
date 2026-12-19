use super::*;
use crate::ingress::{
    Backend, Channel, Opening, Publication, lease::Reservation, policy::Sni, quota::Quota,
};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufWriter, duplex, join},
    sync::watch,
};
use uuid::Uuid;

const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: site.localhost\r\n\r\n";
const OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
const OFFER: &[u8] =
    b"GET / HTTP/1.1\r\nHost: site.localhost\r\nOrigin: https://site.localhost\r\n\
    Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
    Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
const SWITCH: &[u8] = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
    Connection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";

struct App {
    live: Arc<AtomicBool>,
    response: &'static [u8],
}

impl Backend for App {
    fn available(&self) -> bool {
        self.live.load(Ordering::Relaxed)
    }
    fn open(&self) -> Opening<'_> {
        Box::pin(async move {
            let (stream, mut app) = duplex(1024);
            let response = self.response;
            tokio::spawn(async move {
                app.read_u8().await.unwrap();
                app.write_all(response).await.unwrap();
                let _ = tokio::io::copy(&mut app, &mut tokio::io::sink()).await;
            });
            Ok(Box::new(stream) as Channel)
        })
    }
}

fn connection(reservation: Arc<Reservation>) -> Arc<Connection> {
    Arc::new(Connection {
        name: Sni::local("site.localhost".into()).unwrap(),
        port: 443,
        peer: std::net::Ipv4Addr::LOCALHOST.into(),
        identity: String::new(),
        dashboard: None,
        reservation,
        streams: Arc::new(Quota::new(4)),
        _permits: vec![],
        header_deadline: Duration::from_secs(1),
    })
}

async fn blocked(request: &[u8], response: &'static [u8], buffer: usize) {
    let (listener, lifetime) = watch::channel(());
    let owner = Uuid::new_v4();
    let reservation = Arc::new(Reservation::new(owner, lifetime));
    let live = Arc::new(AtomicBool::new(true));
    let lease = reservation
        .publish(
            owner,
            Publication {
                run: 1,
                revision: 1,
            },
            App {
                live: live.clone(),
                response,
            },
        )
        .unwrap();
    let (mut input, reader) = duplex(512);
    input.write_all(request).await.unwrap();
    let (mut client, writer) = duplex(12);
    let io = join(reader, BufWriter::with_capacity(buffer, writer));
    let mut server = Box::pin(serve(io, connection(reservation)));
    let mut prefix = [0; 12];
    tokio::select! {
        biased;
        _ = &mut server => panic!("server stopped before writing the response"),
        result = client.read_exact(&mut prefix) => result.unwrap(),
    };
    assert_eq!(&prefix, &response[..12]);
    assert!(!lease.receipt().empty());
    // The socket is writable again. Poll the connection directly before
    // any timer, backend driver or independent cancellation task can run.
    live.store(false, Ordering::Relaxed);
    let mut cx = Context::from_waker(std::task::Waker::noop());
    let resumed = server.as_mut().poll(&mut cx);
    drop(server);
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty(), "resumed stale response: {rest:?}");
    assert!(resumed.is_ready());
    lease.withdraw().await.unwrap();
    drop(listener);
}

#[tokio::test(start_paused = true)]
async fn revoked_before_blocked_write_resumes() {
    blocked(GET, OK, 0).await;
}

#[tokio::test(start_paused = true)]
async fn revoked_before_blocked_flush_resumes() {
    blocked(GET, OK, 512).await;
}

#[tokio::test(start_paused = true)]
async fn revoked_before_switching_protocols_resumes() {
    blocked(OFFER, SWITCH, 0).await;
}

#[tokio::test(start_paused = true)]
async fn closing_a_buffered_pipeline_cannot_finish_a_withdrawn_response() {
    for withdraw in [false, true] {
        let (_listener, lifetime) = watch::channel(());
        let owner = Uuid::new_v4();
        let slot = Reservation::new(owner, lifetime);
        let live = Arc::new(AtomicBool::new(true));
        let lease = slot
            .publish(
                owner,
                Publication {
                    run: 1,
                    revision: 1,
                },
                App {
                    live: live.clone(),
                    response: OK,
                },
            )
            .unwrap();
        let (mut client, writer) = duplex(512);
        let mut wire = Wire {
            io: BufWriter::with_capacity(512, writer),
            framing: None,
            flush: Responses::default(),
        };
        let quota = Arc::new(Quota::new(2));
        for _ in 0..2 {
            let op = slot
                .current()
                .unwrap()
                .enter(&hyper::HeaderMap::new(), "", quota.clone())
                .unwrap();
            wire.flush.start(op);
            wire.write_all(OK).await.unwrap();
            wire.flush.encoded();
        }
        assert!(!lease.receipt().empty());
        live.store(!withdraw, Ordering::Relaxed);
        assert_eq!(wire.shutdown().await.is_err(), withdraw);
        drop(wire);
        let mut received = Vec::new();
        client.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, if withdraw { vec![] } else { OK.repeat(2) });
        assert!(lease.receipt().empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_completed_response_does_not_close_idle_http1_on_lease_expiry() -> anyhow::Result<()> {
    let (_listener, lifetime) = watch::channel(());
    let owner = Uuid::new_v4();
    let reservation = Arc::new(Reservation::new(owner, lifetime));
    let lease = reservation.publish(
        owner,
        Publication {
            run: 1,
            revision: 1,
        },
        App {
            live: Arc::new(AtomicBool::new(true)),
            response: OK,
        },
    )?;
    let (client, stream) = duplex(512);
    let server = tokio::spawn(serve(stream, connection(reservation)));
    let (mut http, driver) = hyper::client::conn::http1::handshake(TokioIo::new(client)).await?;
    let driver = tokio::spawn(driver);
    let get = || {
        Request::builder()
            .header("Host", "site.localhost")
            .body(http_body_util::Empty::<Bytes>::new())
            .unwrap()
    };
    let response = http.send_request(get()).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.collect().await?.to_bytes(), "ok");
    // Advance past the route lease, keeping the transport within the
    // HTTP/1 header timeout. There is no new socket or reconnect here.
    tokio::time::advance(Duration::from_secs(8)).await;
    assert!(!lease.witness().live() && lease.receipt().empty());
    let response = http.send_request(get()).await?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(response.collect().await?.to_bytes().is_empty());
    drop(http);
    driver.await??;
    server.await?;
    Ok(())
}
