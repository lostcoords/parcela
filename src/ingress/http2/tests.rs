use super::*;
use crate::ingress::{
    Access, Backend, Channel, Opening, Publication, grant::COOKIE, lease::Reservation, policy::Sni,
    quota::Quota,
};
use std::{net::Ipv4Addr, task::Waker};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex},
    sync::watch,
    time::{advance, sleep},
};
use uuid::Uuid;

struct App(mpsc::UnboundedSender<DuplexStream>);

impl Backend for App {
    fn open(&self) -> Opening<'_> {
        let (stream, app) = duplex(4096);
        self.0.send(app).unwrap();
        Box::pin(async move { Ok(Box::new(stream) as Channel) })
    }
}

#[tokio::test(start_paused = true)]
async fn driver_resets_only_expired_stream_before_flushing_queued_data() {
    for flush_headers in [false, true] {
        timeout(Duration::from_secs(5), queued_replies(flush_headers))
            .await
            .expect("HTTP/2 driver stalled");
    }
}

async fn queued_replies(flush_headers: bool) {
    let (_listener, lifetime) = watch::channel(());
    let account = Uuid::new_v4();
    let reservation = Arc::new(Reservation::new(account, lifetime));
    let (tx, mut apps) = mpsc::unbounded_channel();
    let lease = reservation
        .bind(
            account,
            Publication {
                run: 1,
                revision: 1,
            },
            Arc::new(App(tx)),
            Access::Paired,
        )
        .unwrap();
    let tokens = ["a".repeat(32), "b".repeat(32)];
    let first = lease
        .approve("local", &tokens[0], Duration::from_secs(1))
        .unwrap();
    let second = lease
        .approve("local", &tokens[1], Duration::from_secs(4))
        .unwrap();
    let quota = Arc::new(Quota::new(2));
    let conn = Arc::new(Connection {
        name: Sni::local("site.localhost".into()).unwrap(),
        port: 443,
        peer: Ipv4Addr::LOCALHOST.into(),
        identity: "local".into(),
        dashboard: None,
        reservation,
        streams: quota.clone(),
        pool: Default::default(),
        _permits: vec![],
        header_deadline: Duration::from_secs(10),
    });
    let (client, socket) = duplex(4096);
    let mut server = Box::pin(serve(socket, conn));
    let (mut sender, client) = h2::client::handshake(client).await.unwrap();
    let client = tokio::spawn(client);
    let [mut expired, healthy] = tokens.map(|token| {
        let request = Request::get("https://site.localhost/")
            .header(header::COOKIE, format!("{COOKIE}={token}"))
            .body(())
            .unwrap();
        sender.send_request(request, true).unwrap().0
    });

    let mut backends = tokio::select! {
        biased;
        apps = async { [apps.recv().await.unwrap(), apps.recv().await.unwrap()] } => apps,
        _ = &mut server => panic!("server closed before admission"),
    };
    for app in &mut backends {
        app.read_u8().await.unwrap();
        app.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n")
            .await
            .unwrap();
    }
    let body = if flush_headers {
        Some(tokio::select! {
            reply = &mut expired => reply.unwrap().into_body(),
            _ = &mut server => panic!("server closed before headers"),
        })
    } else {
        None
    };

    // Park the connection while both stream tasks finish queueing DATA.
    // With time paused, sleep advances only once those tasks idle.
    for mut app in backends {
        app.write_all(b"ok").await.unwrap();
    }
    sleep(Duration::from_millis(1)).await;
    assert_eq!(quota.used(), 2);

    // Advance the clock but do not yield to the independent stream tasks
    // until the connection has handled the first wake after expiry.
    let mut cx = Context::from_waker(Waker::noop());
    let mut tick = std::pin::pin!(advance(Duration::from_secs(1)));
    assert!(tick.as_mut().poll(&mut cx).is_pending());
    assert!(server.as_mut().poll(&mut cx).is_pending());
    let server = tokio::spawn(server);
    tick.await;
    let reset = match body {
        Some(mut body) => {
            drop(expired);
            body.data().await.unwrap().unwrap_err()
        }
        None => expired.await.unwrap_err(),
    };
    assert_eq!(reset.reason(), Some(Reason::CANCEL));
    let mut body = healthy.await.unwrap().into_body();
    assert_eq!(body.data().await.unwrap().unwrap(), b"ok"[..]);
    first.revoke().await.unwrap();
    second.revoke().await.unwrap();
    assert_eq!(quota.used(), 0);
    drop((body, sender));
    client.await.unwrap().unwrap();
    server.await.unwrap();
    lease.withdraw().await.unwrap();
}
