use super::*;
use tokio::{
    sync::Notify,
    time::{advance, pause, resume},
};

const LIMIT: Duration = Duration::from_secs(2);

async fn idle() {
    tokio::task::yield_now().await;
    pause();
    advance(Duration::from_millis(5100)).await;
    tokio::task::yield_now().await;
    advance(Duration::from_millis(300)).await;
    resume();
}

fn post(path: &str) -> Request<Bytes> {
    Request::post(path)
        .header("host", CONTROL)
        .header("origin", format!("https://{CONTROL}"))
        .body(Bytes::new())
        .unwrap()
}

#[tokio::test]
async fn partial_heads_yield_capacity_while_stop_logout_another_peer_and_dashboard_stay_live()
-> Result<()> {
    let f = DeviceFixture::new().await?;
    let mut blocked = Vec::new();
    // Complete TLS then stop in the HTTP/1 head, HTTP/2 preface, idle
    // HTTP/2 session or a HEADERS block without END_HEADERS.
    let preface = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00";
    let partial = [
        preface.as_slice(),
        b"\x00\x00\x01\x01\x01\x00\x00\x00\x01\x82",
    ]
    .concat();
    for (protocol, bytes) in [
        (b"http/1.1".as_slice(), b"GET / HTTP/1.1\r\nHos".as_slice()),
        (b"h2", b"PRI *"),
        (b"h2", preface),
        (b"h2", &partial),
    ] {
        let (mut client, server) = f
            .connect(CONTROL, f.proof(), protocol, |_, _| async {
                panic!("incomplete control request")
            })
            .await?;
        client.write_all(bytes).await?;
        blocked.push((client, server));
    }
    assert!(blocked.iter().all(|(_, server)| !server.is_finished()));
    for path in ["/inspect", "/stop?redirect=1", "/confirm"] {
        assert_eq!(
            f.request(CONTROL, post(path)).await?.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }
    for path in ["/stop", "/logout"] {
        assert_eq!(
            f.request(CONTROL, post(path)).await?.status(),
            StatusCode::OK
        );
    }
    let second = || f.device.peer("other", 33, NonZeroU64::MIN);
    let _approval = f.site.approve(&second()?, Uuid::new_v4())?;
    let mut other = f
        .tls(
            CONTROL,
            Evidence {
                peer: second()?,
                ..f.proof()
            },
            b"http/1.1",
        )
        .await?;
    other
        .write_all(format!("GET / HTTP/1.1\r\nHost: {CONTROL}\r\n\r\n").as_bytes())
        .await?;
    let mut status = [0; 12];
    timeout(LIMIT, other.read_exact(&mut status)).await??;
    assert_eq!(&status, b"HTTP/1.1 200");

    let mut reserved = f.proof();
    reserved.peer.control_only();
    let mut dashboard = f.tls(DEVICE, reserved, b"http/1.1").await?;
    let mut marker = [0; 9];
    timeout(LIMIT, dashboard.read_exact(&mut marker)).await??;
    assert_eq!(&marker, b"dashboard");

    idle().await;
    for (_client, server) in blocked {
        timeout(LIMIT, server).await??;
    }
    assert_eq!(
        f.request(CONTROL, post("/inspect")).await?.status(),
        StatusCode::OK
    );
    Ok(())
}

#[tokio::test]
async fn a_blocked_socket_and_zero_window_response_cannot_retain_permits() -> Result<()> {
    let f = DeviceFixture::new().await?;
    let (started, mut ready) = mpsc::unbounded_channel();
    let (mut h1, first) = f
        .connect(CONTROL, f.proof(), b"http/1.1", move |_, _| {
            let _ = started.send(());
            async { Response::new(Bytes::from(vec![1; 2 * 1024 * 1024])) }
        })
        .await?;
    h1.write_all(format!("GET / HTTP/1.1\r\nHost: {CONTROL}\r\n\r\n").as_bytes())
        .await?;
    assert_eq!(timeout(LIMIT, ready.recv()).await?, Some(()));
    let (stream, second) = f
        .connect(CONTROL, f.proof(), b"h2", |_, _| async {
            Response::new(Bytes::from_static(b"blocked"))
        })
        .await?;
    let (mut send, driver) = h2::client::Builder::new()
        .initial_window_size(0)
        .handshake::<_, Bytes>(stream)
        .await?;
    tokio::spawn(driver);
    let (reply, _) =
        send.send_request(Request::get(format!("https://{CONTROL}/")).body(())?, true)?;
    let held = timeout(LIMIT, reply).await??;
    assert_eq!(held.status(), StatusCode::OK);
    assert!(!first.is_finished() && !second.is_finished());
    idle().await;
    timeout(LIMIT, first).await??;
    timeout(LIMIT, second).await??;
    drop((held, h1));
    Ok(())
}

#[tokio::test]
async fn one_busy_http2_connection_keeps_space_for_stop_and_logout_and_preserves_active_work()
-> Result<()> {
    let f = DeviceFixture::new().await?;
    let release = Arc::new(Notify::new());
    let blocked = release.clone();
    let (started, mut ready) = mpsc::unbounded_channel();
    let (stream, server) = f
        .connect(CONTROL, f.proof(), b"h2", move |_, req| {
            let blocked = blocked.clone();
            let started = started.clone();
            async move {
                if req.uri().path() == "/inspect" {
                    let _ = started.send(());
                    blocked.notified().await;
                }
                Response::new(Bytes::new())
            }
        })
        .await?;
    let (mut send, drive) = http2::handshake(TokioExecutor::new(), TokioIo::new(stream)).await?;
    tokio::spawn(drive);
    let post = |path| post(&format!("https://{CONTROL}{path}")).map(Full::new);
    let mut pending = Vec::new();
    for _ in 0..6 {
        pending.push(tokio::spawn(send.send_request(post("/inspect"))));
        assert_eq!(timeout(LIMIT, ready.recv()).await?, Some(()));
    }
    idle().await;
    assert!(!server.is_finished());
    for (path, expected) in [
        ("/inspect", StatusCode::TOO_MANY_REQUESTS),
        ("/stop", StatusCode::OK),
        ("/logout", StatusCode::OK),
    ] {
        assert_eq!(
            timeout(LIMIT, send.send_request(post(path)))
                .await??
                .status(),
            expected
        );
    }
    release.notify_waiters();
    for job in pending {
        assert_eq!(timeout(LIMIT, job).await???.status(), StatusCode::OK);
    }
    Ok(())
}

#[tokio::test]
async fn an_unanswered_ping_releases_a_connection_even_with_a_pending_handler() -> Result<()> {
    let f = DeviceFixture::new().await?;
    let (started, mut ready) = mpsc::unbounded_channel();
    let (stream, server) = f
        .connect(CONTROL, f.proof(), b"h2", move |_, _| {
            let started = started.clone();
            async move {
                let _ = started.send(());
                std::future::pending().await
            }
        })
        .await?;
    let (mut send, mut drive) = h2::client::handshake(stream).await?;
    let (_reply, _body) =
        send.send_request(Request::get(format!("https://{CONTROL}/")).body(())?, true)?;
    tokio::select! {
        _ = &mut drive => panic!("connection closed before dispatch"),
        signal = timeout(LIMIT, ready.recv()) => assert_eq!(signal?, Some(())),
    }
    // Keep the client alive without polling it. Give the independent
    // certificate worker a chance to finish each renewal between jumps.
    for _ in 0..3 {
        let before = f.certs.get(CONTROL).unwrap();
        idle().await;
        timeout(LIMIT, async {
            while Arc::ptr_eq(&before, &f.certs.get(CONTROL).unwrap()) {
                tokio::task::yield_now().await;
            }
        })
        .await?;
    }
    assert!(f._control.active());
    timeout(LIMIT, server).await??;
    assert_eq!(timeout(LIMIT, ready.recv()).await?, None);
    Ok(())
}
