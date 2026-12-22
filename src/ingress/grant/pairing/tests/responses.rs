use super::*;
use crate::ingress::{Opening, forward::Connection, policy::Sni, quota::Quota};
use serde_json::json;
use time::OffsetDateTime;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex},
    sync::mpsc,
};

const SHARE_SECONDS: u64 = 4;

#[derive(Default)]
struct App(Mutex<Option<DuplexStream>>);

impl Backend for App {
    fn open(&self) -> Opening<'_> {
        Box::pin(async {
            let stream = self
                .0
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| std::io::Error::other("offline"))?;
            Ok(Box::new(stream) as _)
        })
    }
}

impl App {
    fn fixture() -> (Fixture, Arc<Connection>, Arc<Self>) {
        let app = Arc::new(Self::default());
        let (fixture, reservation) = Fixture::bind(SHARE_SECONDS, app.clone());
        let conn = Arc::new(Connection {
            name: Sni::local(NAME.into()).unwrap(),
            port: 1443,
            peer: Ipv4Addr::LOCALHOST.into(),
            identity: "one".into(),
            dashboard: None,
            reservation,
            streams: Arc::new(Quota::new(8)),
            pool: Default::default(),
            _permits: vec![],
            header_deadline: Duration::from_secs(2),
        });
        (fixture, conn, app)
    }

    async fn respond(
        &self,
        conn: &Arc<Connection>,
        cookie: &str,
        response: &[u8],
    ) -> Result<StatusCode> {
        let mut backend = self.connect();
        let request = tokio::spawn(forward::handle(app_request(cookie), conn.clone(), None));
        backend.read_u8().await?;
        backend.write_all(response).await?;
        Ok(request.await?.status())
    }

    fn connect(&self) -> DuplexStream {
        let (stream, peer) = duplex(4096);
        assert!(self.0.lock().unwrap().replace(stream).is_none());
        peer
    }
}

fn app_request(cookie: &str) -> Request<Payload> {
    Request::builder()
        .uri("/private?token=hidden")
        .header(header::HOST, format!("{NAME}:1443"))
        .header(header::COOKIE, cookie)
        .body(
            Empty::<Bytes>::new()
                .map_err(|never| match never {})
                .boxed_unsync(),
        )
        .unwrap()
}

impl Fixture {
    fn visitor(&self, id: Uuid) -> Visitor {
        self.share
            .visitors()
            .unwrap()
            .into_iter()
            .find(|v| v.id == id)
            .unwrap()
    }

    fn activate(&self) -> (Uuid, String) {
        let (id, offer) = self.request();
        assert!(self.visitor(id).last_app_response.is_none());
        self.share.approve(id).unwrap();
        assert!(self.visitor(id).last_app_response.is_none());
        let cookie = first_cookie(&self.result(&navigation(ENTER, Some(&offer)), "one"));
        let visitor = self.visitor(id);
        assert_eq!(visitor.state, VisitorState::Active);
        assert_eq!(json!(visitor).get("last_app_response"), Some(&json!(null)));
        (id, cookie)
    }
}

#[tokio::test(start_paused = true)]
async fn only_final_app_headers_update_the_approved_visitor() -> Result<()> {
    let (f, conn, app) = App::fixture();
    let (id, cookie) = f.activate();
    let get = |cookie: &str| forward::handle(app_request(cookie), conn.clone(), None);
    assert_eq!(get("unrelated=1").await.status(), StatusCode::FORBIDDEN);
    assert_eq!(get(&cookie).await.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(f.visitor(id).last_app_response, None);

    let before = OffsetDateTime::now_utc().unix_timestamp();
    let forbidden =
        b"HTTP/1.1 403 Forbidden\r\nSet-Cookie: app=secret\r\nContent-Length: 6\r\n\r\nsecret";
    assert_eq!(
        app.respond(&conn, &cookie, forbidden).await?,
        StatusCode::FORBIDDEN
    );
    let visitor = f.visitor(id);
    let denied = visitor.last_app_response.unwrap();
    assert!((before..=OffsetDateTime::now_utc().unix_timestamp()).contains(&denied.at_unix));
    let report = json!(visitor);
    assert_eq!(
        report["last_app_response"],
        json!({"status":403, "at_unix":denied.at_unix})
    );
    assert_eq!(
        serde_json::from_value::<Visitor>(report)?.last_app_response,
        Some(denied)
    );
    // Even when the upstream tries to switch protocols, a 1xx response
    // and the edge's own error must never replace the last app status.
    let upgrade =
        b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
    assert_eq!(
        app.respond(&conn, &cookie, upgrade).await?,
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(get(&cookie).await.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(f.visitor(id).last_app_response, Some(denied));

    let mut backend = app.connect();
    let (tx, mut rx) = mpsc::channel(1);
    let request = tokio::spawn(forward::handle(app_request(&cookie), conn, Some(tx)));
    backend.read_u8().await?;
    backend
        .write_all(b"HTTP/1.1 103 Early Hints\r\n\r\n")
        .await?;
    assert_eq!(
        rx.recv().await.unwrap().response.status(),
        StatusCode::EARLY_HINTS
    );
    assert_eq!(f.visitor(id).last_app_response, Some(denied));
    // A streaming body need not finish for the owner to see the app's status.
    backend
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n")
        .await?;
    let reply = request.await?;
    assert_eq!(reply.status(), StatusCode::OK);
    assert_eq!(f.visitor(id).last_app_response.unwrap().status, 200);
    drop(reply);
    advance(Duration::from_secs(SHARE_SECONDS)).await;
    assert!(f.share.visitors().is_err());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn revocation_cancels_pending_headers_and_never_transfers_an_observation() -> Result<()> {
    let (f, conn, app) = App::fixture();
    let (id, cookie) = f.activate();
    let denied = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
    assert_eq!(
        app.respond(&conn, &cookie, denied).await?,
        StatusCode::FORBIDDEN
    );
    let (sibling, other_cookie) = f.activate();
    let ok = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
    assert_eq!(app.respond(&conn, &other_cookie, ok).await?, StatusCode::OK);
    assert_eq!(f.visitor(id).last_app_response.unwrap().status, 403);
    let get = |cookie: &str| forward::handle(app_request(cookie), conn.clone(), None);
    let mut backend = app.connect();
    let pending = tokio::spawn(get(&cookie));
    backend.read_u8().await?;
    f.share.revoke(id).await?;
    assert_eq!(pending.await?.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(get(&cookie).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(f.share.visitors()?.len(), 1);
    assert_eq!(f.visitor(sibling).last_app_response.unwrap().status, 200);
    let (replacement, _) = f.activate();
    assert_ne!(id, replacement);
    Ok(())
}
