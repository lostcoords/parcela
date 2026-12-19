//! The only listener in this fixture is an explicit loopback port. No host
//! credential, real provider, system trust, device or private DNS is involved.
use super::*;
use crate::{
    ingress::{
        issuer::Certificates,
        tailnet::{Coverage, Device, Evidence, Listener, Naming, Reviewer, TestOperator},
    },
    review::fixture,
};
use anyhow::Context;
use std::{
    env, fs,
    io::Write,
    num::NonZeroU64,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpListener,
};

const HOST: &str = "review.parcela.test";
const ZONE: &str = "apps.preview.test";

struct Site {
    control: Control,
    gateway: Gateway,
    relay: Relay,
    coverage: Coverage,
    _sockets: tempfile::TempDir,
}
impl Site {
    async fn shutdown(&self) -> Result<()> {
        self.control.shutdown().await?;
        self.gateway.shutdown().await
    }
}

async fn device(
    execution: Option<Execution>,
) -> Result<(Site, Listener, Reviewer, TestOperator, fixture::Provider)> {
    let (policy, github, installation, provider) = fixture::provider(HOST)?;
    let account = policy.account;
    let sockets = tempfile::tempdir()?;
    let endpoint = Endpoint::fixture(HOST, account, sockets.path().join("review.sock"));
    let control = Control::open(policy, github, installation, endpoint.clone(), execution).await?;
    let (gateway, relay, coverage, listener, peer, operator) = edge(endpoint, account).await?;
    let site = Site {
        control,
        gateway,
        relay,
        coverage,
        _sockets: sockets,
    };
    Ok((site, listener, peer, operator, provider))
}

async fn edge(
    endpoint: Endpoint,
    account: Uuid,
) -> Result<(Gateway, Relay, Coverage, Listener, Reviewer, TestOperator)> {
    let certs = Arc::new(Certificates::operator());
    let mut listener = Listener::new(
        Device {
            tailnet: "private".into(),
            fqdn: "parcela-abcdefghij234567.tail-test.ts.net".into(),
            ips: vec!["100.64.0.1".parse()?],
        },
        Naming::Domains(HashMap::from([(account, "trusted.dev.test".into())])),
        certs.clone(),
        Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
    )?;
    let reviews = listener.reviews(HOST, Some(ZONE))?;
    let operator = TestOperator::new(HOST, ZONE)?;
    let coverage = operator
        .coverage(&reviews, certs)?
        .with_test_dns(|_| vec!["100.64.0.1".parse().unwrap()])?;
    let peer = reviews.approve(&listener.peer("test", 12, NonZeroU64::MIN)?, account)?;
    let gateway = Gateway::open(endpoint, coverage.clone()).await?;
    let relay = gateway.attach(peer.clone()).await?;
    Ok((gateway, relay, coverage, listener, peer, operator))
}

fn visit() -> Request<Bytes> {
    Request::get("/acme/shop/pull/42")
        .header("sec-fetch-mode", "navigate")
        .header("sec-fetch-dest", "document")
        .body(Bytes::new())
        .unwrap()
}

#[tokio::test]
async fn a_stable_link_and_foreign_peer_cannot_trigger_an_operation() -> Result<()> {
    let (site, _listener, peer, _operator, provider) = device(None).await?;
    let (_other, _listener2, foreign, _operator2, _provider2) = device(None).await?;
    let login = site.relay.handle(peer.clone(), visit()).await;
    assert_eq!(login.status(), 200);
    assert_eq!(login.headers()["cache-control"], "private, no-store");
    let body = std::str::from_utf8(login.body())?;
    assert!(body.contains("Sign in with GitHub") && !body.contains("Launch and open"));
    assert!(!body.contains("acme/shop"));
    assert!(!body.contains("Review readiness"));
    assert_eq!(login.body(), page::sign_in(Some(42)).body());
    assert_eq!(site.relay.handle(foreign, visit()).await.status(), 403);
    assert_eq!(provider.counts(), (0, 0));
    site.shutdown().await?;
    assert_eq!(site.relay.handle(peer, visit()).await.status(), 403);
    Ok(())
}

fn html(reply: &Reply) -> &str {
    std::str::from_utf8(reply.body()).unwrap()
}

#[test]
fn signing_in_cannot_verify_the_inbox_approval_source_or_slot() {
    let home = page::home("acme/shop", Some(42), Inbox::Unchecked, Preview::Idle);
    let body = html(&home);
    assert_eq!(body.matches("<dt>").count(), 7);
    for (term, value) in [
        ("GitHub sign-in", "Signed in"),
        ("Inbox access", "Refresh to check"),
        ("Independent approval", "Not checked"),
        (
            "Trusted source",
            "Scope pinned · Files pending verification",
        ),
        ("Disposable VM", "Configured · Image pending verification"),
        ("Guest slot", "Awaiting approval check"),
        ("GitHub check reporting", "Off · Optional"),
    ] {
        assert!(
            body.contains(&format!("<dt>{term}</dt><dd>{value}</dd>")),
            "{term}"
        );
    }
    assert!(body.contains(r#"action="/inspect""#));
    assert!(!body.contains(r#"action="/confirm""#));
}

#[test]
fn listing_only_preserves_the_inbox_without_exposing_preview_actions() {
    let public = page::sign_in(Some(42));
    for (issue, reason) in [
        (None, "Previews are disabled"),
        (Some(ExecutionIssue::Limits), "VM resource limits"),
        (Some(ExecutionIssue::Budget), "review budget"),
        (Some(ExecutionIssue::Image), "trusted guest image"),
        (Some(ExecutionIssue::Runtime), "VM runtime"),
    ] {
        assert!(!html(&public).contains(reason));
        let listing = page::inbox("acme/shop", Vec::new(), Preview::Listing(issue));
        assert!(html(&listing).contains("Last refresh succeeded · Read only"));
        let failed = page::home(
            "acme/shop",
            Some(42),
            Inbox::Failed,
            Preview::Listing(issue),
        );
        assert!(html(&failed).contains("Last refresh failed"));
        for reply in [listing, failed] {
            let body = html(&reply);
            assert!(body.contains("Listing only") && body.contains("Ask the operator"));
            assert!(body.contains(reason));
            assert!(body.contains("<dt>Disposable VM</dt><dd>Unavailable</dd>"));
            assert!(body.contains(r#"action="/inbox""#));
            assert!(
                !body.contains(r#"action="/inspect""#) && !body.contains(r#"action="/confirm""#)
            );
        }
    }
}

#[test]
fn blocked_reviews_offer_a_fresh_check_without_replaying_consent() {
    let denied = page::unapproved("acme/shop", 42, Inbox::Refreshed);
    assert_eq!(denied.status(), 403);
    assert!(html(&denied).contains("Could not verify this revision"));
    assert!(html(&denied).contains("<dt>Guest slot</dt><dd>Not checked</dd>"));
    let operation = Uuid::new_v4();
    let busy = page::progress(operation, 42, Phase::SlotBusy);
    assert_eq!(busy.status(), 409);
    assert!(html(&busy).contains("Guest slot busy") && html(&busy).contains("Nothing was queued"));
    let head = "a".repeat(40);
    let occupied = page::slot_busy(42, Some((&head, Inbox::Refreshed)));
    assert_eq!(occupied.status(), 409);
    assert!(html(&occupied).contains("Busy at last check") && html(&occupied).contains(&head));
    assert!(!html(&busy).contains("Verified for this revision"));
    for reply in [denied, busy, occupied] {
        let body = html(&reply);
        assert!(
            body.contains(r#"action="/inspect""#) && body.contains(r#"name="pull" value="42""#)
        );
        assert!(!body.contains(&operation.to_string()));
        assert!(!body.contains("checkbox") && !body.contains("name=\"operation\""));
        assert!(!body.contains("<script") && !body.contains(r#"action="/confirm""#));
        assert_eq!(reply.headers()["cache-control"], "private, no-store");
    }
    let overloaded = page::busy(false);
    assert!(!html(&overloaded).contains("Guest slot") && !html(&overloaded).contains("Sign out"));
}

#[test]
fn rendering_private_titles_never_creates_markup_or_a_script() {
    let item = super::super::installation::Item {
        title: "</bdi><script>alert('test')</script>".to_string(),
        number: 42,
        github: "https://github.com/acme/shop/pull/42".into(),
        draft: false,
        review: Some(format!("https://{HOST}/acme/shop/pull/42")),
    };
    let reply = page::inbox("acme/shop", vec![item], Preview::Idle);
    let body = std::str::from_utf8(reply.body()).unwrap();
    assert!(!body.contains("<script"));
    assert!(body.contains("&lt;script&gt;"));
    assert!(
        reply.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("script-src 'none'")
    );
}

fn machine(budget: Budget) -> Result<Execution> {
    let manifest = Manifest::verify(
        &fs::read("manifest.json")?,
        &env::var("PARCELA_TEST_REVIEW_HASH")?,
    )?;
    ensure!(
        manifest.root() == "web" && manifest.recipe() == "python-http-v1",
        "wrong fixture"
    );
    let prefix = env::var("PARCELA_TEST_QEMU_USR")?;
    // SAFETY: getuid takes no arguments.
    let uid = unsafe { libc::getuid() };
    let runtime = Runtime::open(
        uid,
        Path::new(&prefix),
        &env::var("PARCELA_TEST_QEMU_HASH")?,
        Duration::from_secs(75),
    )?;
    Ok(Execution {
        budget,
        runtime,
        manifest,
        kernel: File::open("kernel")?,
        initrd: File::open("initrd")?,
    })
}

async fn serve(socket: TcpListener, listener: Listener, control: Relay) -> Result<()> {
    loop {
        let (mut tcp, remote) = socket.accept().await?;
        ensure!(remote.ip().is_loopback(), "expected isolated browser");
        let evidence = Evidence {
            peer: listener.peer("test", 12, NonZeroU64::MIN)?,
            source: "100.64.0.2:51513".parse()?,
            destination: "100.64.0.1:443".parse()?,
            service: None,
        };
        let (edge, client) = UnixStream::pair()?;
        client.set_nonblocking(true)?;
        let mut stream = tokio::net::UnixStream::from_std(client)?;
        let handler = control.clone();
        let Ok(connection) = listener.accept_device_with_reviews(
            edge,
            evidence,
            |_, _| async {},
            move |peer, req| {
                let handler = handler.clone();
                async move { handler.handle(peer, req).await }
            },
        ) else {
            continue;
        };
        tokio::spawn(connection);
        tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut tcp, &mut stream).await;
        });
    }
}

fn report(message: &str) {
    println!("\nCONTROL {message}");
}

async fn socket() -> Result<TcpListener> {
    let port: u16 = env::var("PARCELA_TEST_CONTROL_PORT")?.parse()?;
    ensure!(port >= 1024 && env::var("PARCELA_NO_TRUST")? == "1");
    let socket = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    Ok(socket)
}

fn capability() -> Result<(Budget, Option<Execution>)> {
    let dir = Path::new("budget");
    fs::DirBuilder::new().recursive(false).create(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    let path = dir.canonicalize()?;
    Budget::provision(&path)?;
    let budget = Budget::open(&path)?;
    let execution = match env::var("PARCELA_TEST_CONTROL_VM")?.as_str() {
        "0" => None,
        "1" => Some(machine(budget.clone())?),
        _ => anyhow::bail!("expected explicit fixture capability"),
    };
    Ok((budget, execution))
}

async fn drive(
    control: &Control,
    provider: &fixture::Provider,
    budget: &Budget,
    edge: Option<(&Reviewer, &Coverage)>,
) -> Result<()> {
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    report("ready");
    loop {
        let line = tokio::select! {
            result=input.next_line()=>result?.context("driver ended")?,
            _=tokio::time::sleep(Duration::from_secs(60))=>anyhow::bail!("control driver inactive"),
        };
        match line.as_str() {
            "state" => {
                let (grants, revoked) = provider.counts();
                let busy = budget.pending()?.is_some();
                let held = provider.holding();
                report(&format!("{grants} {revoked} {busy} {held}"));
                continue;
            }
            "lose-revoke" => provider.lose_revocation_reply(),
            "warning" => {
                let warning = control.token_warning().context("missing token warning")?;
                ensure!(warning.issue == TokenIssue::Revocation);
                report(if warning.run.is_some() {
                    "contents"
                } else {
                    "inbox"
                });
                continue;
            }
            "hold" => provider.hold_contents(true),
            "renewal" => provider.hold_user(),
            "postboot" | "preboot" => provider.hold_boot_check(budget.clone(), line == "postboot"),
            "shutdown" => control.shutdown().await?,
            "release" => provider.hold_contents(false),
            "head" => provider.change_head(),
            "dismiss" => provider.dismiss(),
            "access" => provider.lose_access(),
            "peer" => edge.context("wrong peer driver")?.0.revoke(),
            "withdraw" => edge
                .context("wrong coverage driver")?
                .1
                .withdraw_test_preview()?,
            "exit" => break,
            _ => anyhow::bail!("unknown control test command"),
        }
        report("ok");
    }
    control.shutdown().await?;
    ensure!(budget.pending()?.is_none(), "review capacity not released");
    let (issued, revoked) = provider.counts();
    ensure!(issued == revoked, "unresolved installation tokens");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "scripts/check-native-review-control-vm only"]
async fn browser() -> Result<()> {
    let socket = socket().await?;
    let (budget, execution) = capability()?;
    let (site, listener, peer, operator, provider) = device(execution).await?;
    File::create_new("operator.pem")?.write_all(operator.pem.as_bytes())?;
    let server = tokio::spawn(serve(socket, listener, site.relay.clone()));
    drive(
        &site.control,
        &provider,
        &budget,
        Some((&peer, &site.coverage)),
    )
    .await?;
    site.gateway.shutdown().await?;
    ensure!(!server.is_finished(), "control adapter stopped");
    server.abort();
    report("closed");
    Ok(())
}

// These two ignored drivers run in separate processes and UIDs inside a
// disposable outer VM. Use the ordinary fixed path and OS authorization.
const EDGE: u32 = 1511;
const SERVICE: u32 = 1512;
const ACCOUNT: Uuid = Uuid::from_u128(1);

fn assigned(uid: u32) -> Result<Endpoint> {
    ensure!(
        crate::machine::ipc::uid() == uid
            && env::var("PARCELA_NO_TRUST")? == "1"
            && fs::read_to_string("/proc/cmdline")?
                .split_ascii_whitespace()
                .any(|word| word == "parcelavm"),
        "expected disposable review role"
    );
    Endpoint::new(Assignment {
        installation: Uuid::from_u128(2),
        revision: Uuid::from_u128(3),
        account: ACCOUNT,
        control: HOST.into(),
        edge_uid: EDGE,
        review_uid: SERVICE,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "scripts/check-native-review-roles-vm only"]
async fn service_process() -> Result<()> {
    let endpoint = assigned(SERVICE)?;
    let (policy, github, installation, provider) = fixture::provider(HOST)?;
    let (budget, execution) = capability()?;
    let control = Control::open(policy, github, installation, endpoint, execution).await?;
    drive(&control, &provider, &budget, None).await?;
    report("closed");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "scripts/check-native-review-roles-vm only"]
async fn edge_process() -> Result<()> {
    let endpoint = assigned(EDGE)?;
    let socket = socket().await?;
    let (gateway, relay, coverage, listener, peer, operator) = edge(endpoint, ACCOUNT).await?;
    File::create_new("operator.pem")?.write_all(operator.pem.as_bytes())?;
    let server = tokio::spawn(serve(socket, listener, relay));
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    report("ready");
    loop {
        let line = tokio::time::timeout(Duration::from_secs(120), input.next_line())
            .await??
            .context("driver ended")?;
        match line.as_str() {
            "peer" => peer.revoke(),
            "withdraw" => coverage.withdraw_test_preview()?,
            "exit" => break,
            _ => anyhow::bail!("unknown edge test command"),
        }
        report("ok");
    }
    gateway.shutdown().await?;
    ensure!(!server.is_finished(), "review edge stopped");
    server.abort();
    report("closed");
    Ok(())
}

#[tokio::test]
async fn cancelling_a_shutdown_waiter_cannot_release_a_worker_or_keep_tls_alive() -> Result<()> {
    let (site, _listener, _peer, _operator, _provider) = device(None).await?;
    let coverage = site.coverage.clone();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    drop(site.control.0.state.tasks.blocking(move || gate.recv())?);
    let lock = site._sockets.path().join("review.lock");
    let retained = site.control.clone();
    let timeout = Duration::from_millis(15);
    assert!(
        tokio::time::timeout(timeout, site.control.shutdown())
            .await
            .is_err()
    );
    site.gateway.shutdown().await?;
    let replacement = coverage.control().await?;
    assert!(
        tokio::time::timeout(timeout, retained.shutdown())
            .await
            .is_err()
    );
    assert!(crate::state::private::Lock::try_acquire(&lock)?.is_none());
    release.send(())?;
    let (a, b) = tokio::join!(site.shutdown(), retained.shutdown());
    a?;
    b?;
    assert!(replacement.active());
    drop(retained);
    drop(site.control);
    assert!(crate::state::private::Lock::try_acquire(&lock)?.is_some());
    Ok(())
}
