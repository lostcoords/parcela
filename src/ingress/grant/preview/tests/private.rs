//! Real TLS over the adapter's connected Unix socket. No DNS, host listener,
//! login, installed keys or guest process is involved.
mod deadlines;

use super::*;
use crate::ingress::{
    Channel, Opening,
    issuer::Certificates,
    tailnet::{
        Coverage, CoverageLease, Device, Evidence, Listener, Naming, Reviewer, Reviews,
        TestOperator,
    },
};
use hyper::{
    Response,
    client::conn::{http1, http2},
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::{ClientConfig, pki_types::ServerName};
use std::{
    collections::HashMap,
    num::NonZeroU64,
    os::unix::net::UnixStream,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, duplex},
    sync::mpsc,
};
use tokio_rustls::{TlsConnector, client::TlsStream};

const DEVICE: &str = "parcela-abcdefghij234567.tail-test.ts.net";
const CONTROL: &str = "review.control.test";
const ZONE: &str = "apps.preview.test";
const APP: &str = "one.dev.example";

struct DeviceFixture {
    device: Listener,
    site: Reviews,
    reviewer: Reviewer,
    tls: ClientConfig,
    certs: Arc<Certificates>,
    coverage: Coverage,
    _control: CoverageLease,
    _operator: TestOperator,
    calls: Arc<AtomicUsize>,
}

impl DeviceFixture {
    async fn new() -> Result<Self> {
        let crypto = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let operator = TestOperator::new(CONTROL, ZONE)?;
        let certs = Arc::new(Certificates::operator());
        for name in [DEVICE, APP] {
            let slot = certs.reserve(name, Uuid::new_v4())?;
            slot.load_operator(&operator.exact(name)?, &operator.roots, &crypto)
                .await?;
        }
        let account = Uuid::new_v4();
        let mut device = Listener::new(
            Device {
                tailnet: "private".into(),
                fqdn: DEVICE.into(),
                ips: vec!["100.64.0.1".parse()?],
            },
            Naming::Domains(HashMap::from([(account, "dev.example".into())])),
            certs.clone(),
            crypto.clone(),
        )?;
        let site = device.reviews(CONTROL, Some(ZONE))?;
        let coverage = operator
            .coverage(&site, certs.clone())?
            .with_test_dns(|_| vec!["100.64.0.1".parse().unwrap()])?;
        let control = coverage.control().await?;
        let reviewer = site.approve(&device.peer("visitor", 12, NonZeroU64::MIN)?, account)?;
        let tls = ClientConfig::builder_with_provider(crypto)
            .with_safe_default_protocol_versions()?
            .with_root_certificates(operator.roots.clone())
            .with_no_client_auth();
        Ok(Self {
            device,
            site,
            reviewer,
            tls,
            certs,
            calls: Arc::default(),
            coverage,
            _operator: operator,
            _control: control,
        })
    }

    fn proof(&self) -> Evidence {
        Evidence {
            peer: self.device.peer("visitor", 12, NonZeroU64::MIN).unwrap(),
            source: "100.64.0.2:51513".parse().unwrap(),
            destination: "100.64.0.1:443".parse().unwrap(),
            service: None,
        }
    }

    async fn tls(
        &self,
        name: &str,
        evidence: Evidence,
        alpn: &[u8],
    ) -> Result<TlsStream<tokio::net::UnixStream>> {
        let calls = self.calls.clone();
        let (stream, _) = self
            .connect(name, evidence, alpn, move |peer, request| {
                calls.fetch_add(1, Ordering::Relaxed);
                async move {
                    Response::new(Bytes::from(format!(
                        "{} {} {} {}",
                        peer.id(),
                        peer.account(),
                        request.uri().path(),
                        String::from_utf8_lossy(request.body())
                    )))
                }
            })
            .await?;
        Ok(stream)
    }

    async fn connect<H, T>(
        &self,
        name: &str,
        evidence: Evidence,
        alpn: &[u8],
        review: H,
    ) -> Result<(
        TlsStream<tokio::net::UnixStream>,
        tokio::task::JoinHandle<()>,
    )>
    where
        H: Fn(Reviewer, Request<Bytes>) -> T + Send + Sync + 'static,
        T: Future<Output = Response<Bytes>> + Send + 'static,
    {
        let (edge, client) = UnixStream::pair()?;
        let job = tokio::spawn(self.device.accept_device_with_reviews(
            edge,
            evidence,
            |mut stream, _| async move {
                let _ = stream.write_all(b"dashboard").await;
                let _ = stream.shutdown().await;
            },
            review,
        )?);
        let mut config = self.tls.clone();
        if !alpn.is_empty() {
            config.alpn_protocols.push(alpn.to_vec());
        }
        client.set_nonblocking(true)?;
        let stream = TlsConnector::from(Arc::new(config))
            .connect(
                ServerName::try_from(name.to_owned())?,
                tokio::net::UnixStream::from_std(client)?,
            )
            .await?;
        Ok((stream, job))
    }

    async fn request(&self, host: &str, req: Request<Bytes>) -> Result<Response<Bytes>> {
        let stream = self.tls(host, self.proof(), b"http/1.1").await?;
        let (mut send, drive) = http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(drive);
        let response = send.send_request(req.map(Full::new)).await?;
        let (parts, body) = response.into_parts();
        Ok(Response::from_parts(
            parts,
            body.collect().await?.to_bytes(),
        ))
    }
}

struct GuestApp {
    launch: Uuid,
    events: mpsc::UnboundedSender<String>,
}

impl sealed::Guest for GuestApp {}
impl Guest for GuestApp {
    fn launch_id(&self) -> Uuid {
        self.launch
    }
}

impl Backend for GuestApp {
    fn open(&self) -> Opening<'_> {
        let events = self.events.clone();
        Box::pin(async move {
            let (channel, mut guest) = duplex(8192);
            tokio::spawn(async move {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    if guest.read_buf(&mut request).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let stream = request.starts_with(b"GET /stream ");
                let upgrade = request.starts_with(b"GET /ws ");
                let _ = events.send(String::from_utf8(request).unwrap());
                if stream || upgrade {
                    let reply = if stream {
                        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/event-stream\r\n\r\n1\r\nx\r\n"
                    } else {
                        "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n"
                    };
                    let _ = guest.write_all(reply.as_bytes()).await;
                    let _ = guest.read_u8().await;
                    let _ = events.send("closed".into());
                } else {
                    let _ = guest.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nSet-Cookie: bad=1; Domain=preview.example\r\nSet-Cookie: good=1; Path=/\r\nAlt-Svc: h3=\":443\"\r\n\r\nguest").await;
                }
            });
            Ok(Box::new(channel) as Channel)
        })
    }
}

fn get(host: &str, path: &str, cookie: &str) -> Request<Bytes> {
    Request::get(path)
        .header(header::HOST, host)
        .header(header::COOKIE, cookie)
        .body(Bytes::new())
        .unwrap()
}

fn admit(host: &str, origin: &str, ticket: &str) -> Request<Bytes> {
    let (mut parts, _) = form().into_parts();
    parts.headers.insert(header::HOST, host.parse().unwrap());
    parts
        .headers
        .insert(header::ORIGIN, origin.parse().unwrap());
    Request::from_parts(parts, Bytes::from(format!("ticket={ticket}")))
}

#[tokio::test]
async fn only_the_approved_peer_on_the_control_authority_reaches_the_handler() -> Result<()> {
    let f = DeviceFixture::new().await?;
    let mut reserved = f.proof();
    reserved.peer.control_only();
    for invalid in [
        reserved,
        Evidence {
            peer: f.device.peer("stranger", 12, NonZeroU64::MIN)?,
            ..f.proof()
        },
        Evidence {
            peer: f.device.peer("visitor", 13, NonZeroU64::MIN)?,
            ..f.proof()
        },
        Evidence {
            peer: f.device.peer("visitor", 12, NonZeroU64::new(2).unwrap())?,
            ..f.proof()
        },
        Evidence {
            destination: "100.64.0.3:443".parse()?,
            ..f.proof()
        },
        Evidence {
            service: Some((NonZeroU64::MIN, CONTROL.into())),
            ..f.proof()
        },
    ] {
        assert!(f.tls(CONTROL, invalid, b"http/1.1").await.is_err());
    }
    assert!(f.tls(CONTROL, f.proof(), b"").await.is_err());
    let mut dashboard = f.tls(DEVICE, f.proof(), b"http/1.1").await?;
    let mut text = String::new();
    dashboard.read_to_string(&mut text).await?;
    assert_eq!(text, "dashboard");
    for wrong in [APP, DEVICE, "review.control.test:444"] {
        let denied = f.request(CONTROL, get(wrong, "/", "")).await?;
        assert_eq!(denied.status(), StatusCode::MISDIRECTED_REQUEST);
    }
    let mut post = Request::post("/launch")
        .header("host", CONTROL)
        .body(Bytes::from_static(b"form"))?;
    assert_eq!(
        f.request(CONTROL, post.clone()).await?.status(),
        StatusCode::FORBIDDEN
    );
    post.headers_mut()
        .insert(header::ORIGIN, format!("https://{APP}").parse()?);
    assert_eq!(
        f.request(CONTROL, post.clone()).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(f.calls.load(Ordering::Relaxed), 0);
    post.headers_mut()
        .insert(header::ORIGIN, format!("https://{CONTROL}").parse()?);
    let response = f.request(CONTROL, post).await?;
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert_eq!(
        response.body(),
        &format!("{} {} /launch form", f.reviewer.id(), f.reviewer.account())
    );
    let stream = f.tls(CONTROL, f.proof(), b"h2").await?;
    let (mut send, drive) = http2::handshake(TokioExecutor::new(), TokioIo::new(stream)).await?;
    tokio::spawn(drive);
    for (authority, host, expected) in [
        (APP, CONTROL, StatusCode::MISDIRECTED_REQUEST),
        (CONTROL, APP, StatusCode::MISDIRECTED_REQUEST),
        (CONTROL, CONTROL, StatusCode::OK),
    ] {
        let req = Request::get(format!("https://{authority}/"))
            .header("host", host)
            .body(Empty::<Bytes>::new())?;
        assert_eq!(send.send_request(req).await?.status(), expected);
    }
    assert_eq!(f.calls.load(Ordering::Relaxed), 2);
    f.reviewer.revoke();
    assert!(f.tls(CONTROL, f.proof(), b"h2").await.is_err());
    assert!(
        send.send_request(Request::get(format!("https://{CONTROL}/")).body(Empty::<Bytes>::new())?)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn only_a_matching_private_check_and_guest_can_publish() -> Result<()> {
    let f = DeviceFixture::new().await?;
    let session = Uuid::new_v4();
    let run = Uuid::new_v4();
    let mut launch = f.reviewer.launch(run, session)?;
    let host = launch.name();
    let _coverage = f.coverage.launch(&f.reviewer, &host, run).await?;
    let _check = launch.start_check()?;
    let mut fixture = Launch::local_fixture(run, session, 23456)?;
    assert!(
        launch
            .ready_private(Arc::new(App(run)), fixture.start_check()?)
            .is_err()
    );
    assert!(f.tls(&host, f.proof(), b"http/1.1").await.is_err());
    let id = Uuid::new_v4();
    let mut uncovered = f.reviewer.launch(id, session)?;
    let check = uncovered.start_check()?;
    assert!(uncovered.ready_private(Arc::new(App(id)), check).is_err());
    let id = Uuid::new_v4();
    let mut other = f.reviewer.launch(id, session)?;
    let _other = f.coverage.launch(&f.reviewer, &other.name(), id).await?;
    let check = other.start_check()?;
    assert!(other.ready_private(Arc::new(App(run)), check).is_err());
    let id = Uuid::new_v4();
    let mut pending = f.reviewer.launch(id, session)?;
    let _pending = f.coverage.launch(&f.reviewer, &pending.name(), id).await?;
    let current = pending.start_check()?;
    f.reviewer.revoke();
    assert!(pending.ready_private(Arc::new(App(id)), current).is_err());
    Ok(())
}

#[tokio::test]
async fn ticket_handoff_and_peer_loss_affect_only_one_run_on_the_device() -> Result<()> {
    let f = DeviceFixture::new().await?;
    let (events, mut received) = mpsc::unbounded_channel();
    let share = f
        .device
        .reserve(APP, f.reviewer.account(), Uuid::new_v4(), 1, None)?;
    let shared = share.bind(
        Publication {
            run: 1,
            revision: 1,
        },
        Arc::new(GuestApp {
            launch: Uuid::new_v4(),
            events: events.clone(),
        }),
        Access::Paired,
    )?;
    let token = "a".repeat(64);
    let cookie = format!("{COOKIE}={token}");
    let _approved = shared.approve(&f.proof().peer.identity(), &token, Duration::from_secs(60))?;
    let existing = f.proof();
    let run = Uuid::new_v4();
    let mut launch = f.reviewer.launch(run, Uuid::new_v4())?;
    let name = launch.name();
    let _coverage = f.coverage.launch(&f.reviewer, &name, run).await?;
    let suffix = name
        .strip_prefix("pr-")
        .unwrap()
        .strip_suffix(&format!(".{ZONE}"))
        .unwrap();
    assert_eq!(suffix.len(), 16);
    assert!(
        suffix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
    );
    assert!(f.tls(&name, f.proof(), b"http/1.1").await.is_err());
    let check = launch.start_check()?;
    let guest = Arc::new(GuestApp {
        launch: run,
        events,
    });
    let (preview, ticket) = launch.ready_private(guest, check)?;
    let ticket = ticket.into_form_value();
    let stranger = f.device.peer("stranger", 12, NonZeroU64::MIN)?;
    let _stranger = f.site.approve(&stranger, Uuid::new_v4())?;
    for invalid in [
        existing,
        Evidence {
            peer: f.device.peer("stranger", 12, NonZeroU64::MIN)?,
            ..f.proof()
        },
        Evidence {
            peer: f.device.peer("visitor", 12, NonZeroU64::new(2).unwrap())?,
            ..f.proof()
        },
    ] {
        assert!(f.tls(&name, invalid, b"http/1.1").await.is_err());
    }
    let trusted = format!("https://{CONTROL}");
    let form = admit(&name, &trusted, &ticket);
    for wrong in [
        get(&name, "/", &cookie),
        get(&name, PATH, ""),
        admit(&name, "null", &ticket),
        admit(&name, &format!("https://{CONTROL}:443"), &ticket),
        admit(&name, &format!("https://{APP}"), &ticket),
        admit(&name, &trusted, &"0".repeat(64)),
    ] {
        assert_eq!(
            f.request(&name, wrong).await?.status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        f.request(&name, get(CONTROL, "/", "")).await?.status(),
        StatusCode::MISDIRECTED_REQUEST
    );
    let (first, second) = tokio::try_join!(f.request(&name, form.clone()), f.request(&name, form))?;
    let (success, rejected) = if first.status().is_success() {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(success.status(), StatusCode::OK);
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
    let grant = success.headers()[header::SET_COOKIE]
        .to_str()?
        .split(';')
        .next()
        .unwrap();
    assert_eq!(
        f.request(&name, get(&name, PATH, grant)).await?.status(),
        StatusCode::FORBIDDEN
    );
    let write = Request::post("/write")
        .header(header::HOST, &name)
        .header(header::COOKIE, grant)
        .header(header::ORIGIN, &trusted)
        .header("sec-fetch-site", "same-origin")
        .body(Bytes::new())?;
    assert_eq!(
        f.request(&name, write).await?.status(),
        StatusCode::FORBIDDEN
    );
    let wrong_origin = Request::get("/ws")
        .header("host", &name)
        .header("cookie", grant)
        .header("origin", format!("https://{name}:443"))
        .header("connection", "Upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
        .body(Bytes::new())?;
    assert_eq!(
        f.request(&name, wrong_origin).await?.status(),
        StatusCode::FORBIDDEN
    );
    assert!(received.try_recv().is_err());
    let app = f
        .request(
            &name,
            get(&name, "/asset%2Fname?q=1", &format!("{grant}; guest=yes")),
        )
        .await?;
    assert_eq!(app.body(), "guest");
    assert_eq!(app.headers().get_all(header::SET_COOKIE).iter().count(), 1);
    assert_eq!(app.headers()[header::SET_COOKIE], "good=1; Path=/");
    assert!(!app.headers().contains_key("alt-svc"));
    let request = received.try_recv()?.to_ascii_lowercase();
    assert!(request.starts_with("get /asset%2fname?q=1 http/1.1"));
    assert!(request.contains(&format!("host: {name}\r\n")));
    assert!(request.contains("cookie: guest=yes\r\n"));
    assert!(!request.contains("__host-parcela") && !request.contains(&ticket));

    let mut stream = f.tls(&name, f.proof(), b"http/1.1").await?;
    stream
        .write_all(
            format!("GET /stream HTTP/1.1\r\nHost: {name}\r\nCookie: {grant}\r\n\r\n").as_bytes(),
        )
        .await?;
    let mut start = [0; 12];
    timeout(Duration::from_secs(2), stream.read_exact(&mut start)).await??;
    assert_eq!(&start, b"HTTP/1.1 200");
    assert!(received.try_recv()?.starts_with("GET /stream "));
    let mut ws = f.tls(&name, f.proof(), b"http/1.1").await?;
    ws.write_all(format!("GET /ws HTTP/1.1\r\nHost: {name}\r\nCookie: {grant}\r\nOrigin: https://{name}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n").as_bytes()).await?;
    timeout(Duration::from_secs(2), ws.read_exact(&mut start)).await??;
    assert_eq!(&start, b"HTTP/1.1 101");
    assert!(received.try_recv()?.starts_with("GET /ws "));
    f.reviewer.revoke();
    assert!(!preview.heartbeat());
    for _ in 0..2 {
        assert_eq!(
            timeout(Duration::from_secs(2), received.recv())
                .await?
                .as_deref(),
            Some("closed")
        );
    }
    assert!(f.tls(&name, f.proof(), b"http/1.1").await.is_err());
    preview.withdraw().await?;
    assert!(shared.renew());
    assert_eq!(
        f.request(APP, get(APP, "/", &cookie)).await?.body(),
        "guest"
    );
    assert_eq!(f.calls.load(Ordering::Relaxed), 0);
    Ok(())
}
