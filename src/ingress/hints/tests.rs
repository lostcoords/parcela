use super::{Interim, Writer};
use crate::ingress::{
    Backend, Lease, Opening, Publication, forward::Connection, http1, http2, lease::Reservation,
    policy::Sni, quota::Quota,
};
use hyper::{HeaderMap, Request, Response, StatusCode, body::Bytes, header};
use std::{
    future::poll_fn,
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufWriter, DuplexStream, duplex},
    sync::watch,
};
use uuid::Uuid;

const HINT: &[u8] = b"HTTP/1.1 103 Early Hints\r\nLink: </app.css>; rel=preload\r\n\r\n";
const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: app.localhost\r\nConnection: close\r\n\r\n";

struct App {
    stream: Mutex<Option<DuplexStream>>,
    stop_on_open: Option<watch::Sender<()>>,
}

impl Backend for App {
    fn open(&self) -> Opening<'_> {
        if let Some(listener) = &self.stop_on_open {
            listener.send_replace(());
        }
        Box::pin(async { Ok(Box::new(self.stream.lock().unwrap().take().unwrap()) as _) })
    }
}

fn fixture(stop_on_open: bool) -> (watch::Sender<()>, Lease, Arc<Connection>, DuplexStream) {
    let (listener, lifetime) = watch::channel(());
    let account = Uuid::new_v4();
    let reservation = Arc::new(Reservation::new(account, lifetime));
    let (stream, backend) = duplex(4096);
    let lease = reservation
        .publish(
            account,
            Publication {
                run: 1,
                revision: 1,
            },
            App {
                stream: Mutex::new(Some(stream)),
                stop_on_open: stop_on_open.then(|| listener.clone()),
            },
        )
        .unwrap();
    let conn = Arc::new(Connection {
        name: Sni::local("app.localhost".into()).unwrap(),
        port: 443,
        peer: Ipv4Addr::LOCALHOST.into(),
        identity: "local".into(),
        dashboard: None,
        reservation,
        streams: Arc::new(Quota::new(1)),
        pool: Default::default(),
        _permits: vec![],
        header_deadline: Duration::from_secs(10),
    });
    (listener, lease, conn, backend)
}

#[tokio::test(start_paused = true)]
async fn withdrawal_interrupts_a_partial_hint_and_a_blocked_flush() {
    // The unbuffered socket stalls in write_all. Buffering the complete
    // hint moves the stall to flush. Neither peer makes further progress.
    for capacity in [0, 1024] {
        let (_listener, lease, conn, mut backend) = fixture(false);
        let (mut client, socket) = duplex(8);
        let socket = BufWriter::with_capacity(capacity, socket);
        let server = tokio::spawn(http1::serve(socket, conn.clone()));
        client.write_all(GET).await.unwrap();
        backend.read_u8().await.unwrap();
        backend.write_all(HINT).await.unwrap();
        assert_eq!(client.read_u8().await.unwrap(), b'H');
        assert_eq!(conn.streams.used(), 1);
        lease.withdraw().await.unwrap();
        server.await.unwrap();
        assert_eq!(conn.streams.used(), 0);
        let mut rest = Vec::new();
        client.read_to_end(&mut rest).await.unwrap();
        assert!(rest.len() <= 8);
    }
}

fn early_hint(conn: &Connection) -> Interim {
    let op = conn
        .reservation
        .current()
        .unwrap()
        .enter(&HeaderMap::new(), &conn.identity, conn.streams.clone())
        .unwrap();
    let response = Response::builder()
        .status(StatusCode::EARLY_HINTS)
        .body(())
        .unwrap();
    Interim { op, response }
}

#[tokio::test(start_paused = true)]
async fn expired_queued_hint_writes_nothing() {
    let (_listener, _lease, conn, _backend) = fixture(false);
    let hint = early_hint(&conn);
    hint.op.revoked().await;
    let mut output = Vec::new();
    Writer::new(&mut output).write_hint(hint).await.unwrap();
    assert!(output.is_empty());
    assert_eq!(conn.streams.used(), 0);
}

#[tokio::test]
async fn withdrawal_during_a_ready_write_stops_the_next_write_or_flush() {
    use std::{
        io,
        pin::Pin,
        task::{Context, Poll},
    };
    struct StopOnWrite(Option<Lease>, usize);
    impl tokio::io::AsyncWrite for StopOnWrite {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            assert!(self.0.take().is_some(), "wrote again after withdrawal");
            Poll::Ready(Ok(buf.len().min(self.1)))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            panic!("flushed after withdrawal")
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            unreachable!()
        }
    }

    for chunk in [1, usize::MAX] {
        let (_listener, lease, conn, _backend) = fixture(false);
        let mut socket = Writer::new(StopOnWrite(Some(lease), chunk));
        let err = socket.write_hint(early_hint(&conn)).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ConnectionAborted);
    }
}

#[tokio::test(start_paused = true)]
async fn live_hints_arrive_before_final_headers_with_one_stream_permit() {
    let (_listener, lease, conn, mut backend) = fixture(false);
    let (mut client, socket) = duplex(4096);
    let server = tokio::spawn(http1::serve(socket, conn.clone()));
    client.write_all(GET).await.unwrap();
    backend.read_u8().await.unwrap();
    backend.write_all(&HINT.repeat(2)).await.unwrap();
    let mut received = vec![0; HINT.len() * 2];
    client.read_exact(&mut received).await.unwrap();
    assert_eq!(received, HINT.repeat(2));
    assert_eq!(conn.streams.used(), 1);
    backend
        .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
        .await
        .unwrap();
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).await.unwrap();
    assert!(rest.starts_with(b"HTTP/1.1 204 "));
    server.await.unwrap();
    lease.withdraw().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn http2_rechecks_queued_continue_before_sending_it() {
    // The backend opens in the same poll that queues 100 Continue. Stop the
    // listener at that boundary to invalidate the queued reply deterministically.
    for stop_on_open in [true, false] {
        let (_listener, lease, conn, mut backend) = fixture(stop_on_open);
        let (client, socket) = duplex(4096);
        let server = tokio::spawn(http2::serve(socket, conn.clone()));
        let (mut sender, driver) = h2::client::handshake(client).await.unwrap();
        let driver = tokio::spawn(driver);
        let request = Request::post("https://app.localhost/")
            .header(header::EXPECT, "100-continue")
            .body(())
            .unwrap();
        let (mut reply, mut upload) = sender.send_request(request, false).unwrap();
        if !stop_on_open {
            let interim = poll_fn(|cx| reply.poll_informational(cx))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(interim.status(), StatusCode::CONTINUE);
            upload.send_data(Bytes::from_static(b"data"), true).unwrap();
            backend.write_all(HINT).await.unwrap();
            let interim = poll_fn(|cx| reply.poll_informational(cx))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(interim.status(), StatusCode::EARLY_HINTS);
            assert_eq!(interim.headers()[header::LINK], "</app.css>; rel=preload");
            backend
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .await
                .unwrap();
        }
        assert!(poll_fn(|cx| reply.poll_informational(cx)).await.is_none());
        let expected = if stop_on_open {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::NO_CONTENT
        };
        assert_eq!(reply.await.unwrap().status(), expected);
        drop((upload, sender));
        driver.await.unwrap().unwrap();
        server.await.unwrap();
        lease.withdraw().await.unwrap();
    }
}
