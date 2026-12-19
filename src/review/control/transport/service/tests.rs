//! Run the review listener on a disposable socket. No browser request in
//! these tests needs GitHub, a device, or a VM.
use super::*;
use crate::review::{
    authority::{GitHubApp, Policy},
    budget::{Approved, Budget},
    channel::tests::Peer as GuestPeer,
    control::Control,
    installation::Installation,
    provision::{ExecutionIssue, Loaded, Maintenance},
};
use rustls::pki_types::PrivatePkcs8KeyDer;

const HOST: &str = "review.parcela.test";

struct Service {
    control: Control,
    endpoint: Endpoint,
    reviewer: Uuid,
    _dir: tempfile::TempDir,
}

impl Service {
    fn clients() -> Result<(Policy, GitHubApp, Installation)> {
        let policy = Policy {
            control: HOST.into(),
            client_id: "Iv1Fixture".into(),
            account: Uuid::new_v4(),
            repository: 1,
            slug: "acme/shop".into(),
            reviewers: [2].into(),
            authors: [3].into(),
        };
        let github = GitHubApp::new(&policy, "disposable".into())?;
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256)?;
        let installation = Installation::new(
            &policy,
            23,
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )?;
        Ok((policy, github, installation))
    }

    async fn open(edge_uid: u32) -> Result<Self> {
        let (policy, github, installation) = Self::clients()?;
        let dir = tempfile::tempdir()?;
        let mut endpoint = Endpoint::fixture(HOST, policy.account, dir.path().join("review.sock"));
        endpoint.assignment.edge_uid = edge_uid;
        let control = Control::open(policy, github, installation, endpoint.clone(), None).await?;
        Ok(Self {
            control,
            endpoint,
            reviewer: Uuid::new_v4(),
            _dir: dir,
        })
    }

    fn hello(&self, purpose: Purpose) -> Hello {
        Hello {
            assignment: self.endpoint.assignment.clone(),
            version: PROTOCOL,
            reviewer: self.reviewer,
            purpose,
        }
    }

    async fn send(&self, hello: &impl Serialize) -> Result<UnixStream> {
        let mut stream = ipc::connect(&self.endpoint.socket, ipc::uid()).await?;
        write(&mut stream, hello).await?;
        Ok(stream)
    }

    async fn attach(&self) -> Result<(UnixStream, Peer)> {
        let mut stream = self.send(&self.hello(Purpose::Attach)).await?;
        let Welcome::Attached(link) = read(&mut stream, SHORT).await? else {
            anyhow::bail!("registration refused")
        };
        assert!(!link.is_nil());
        let registry = &self.control.0.state.links;
        let peer = registry.lookup(self.reviewer, ipc::peer(&stream)?, link)?;
        assert!(registry.admits(&peer));
        Ok((stream, peer))
    }
}

#[tokio::test]
async fn unavailable_vm_keeps_pinned_maintenance_under_exclusive_enrollment() -> Result<()> {
    use std::{fs, os::unix::fs::PermissionsExt};

    let dir = tempfile::tempdir()?;
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    let id = Budget::provision_pinned(dir.path())?;
    let budget = Budget::open_pinned(dir.path(), id)?;
    let run = Uuid::new_v4();
    let _slot = budget
        .reserve(Approved {
            confirm_by: crate::review::boot_time()? + Duration::from_secs(60),
            run,
            account: Uuid::new_v4(),
            repository: 1,
            pull: 2,
            actor: 3,
            head: "1".repeat(40),
            base: "2".repeat(40),
            image: "a".repeat(64),
        })?
        .context("slot busy")?;
    let db = rusqlite::Connection::open(dir.path().join("review.sqlite3"))?;
    // Simulate a previous boot and one expired audit.
    db.execute(
        "UPDATE runs SET audit=replace(audit,?1,?2)",
        [crate::process::boot_id()?, Uuid::new_v4().to_string()],
    )?;
    let age = || {
        db.execute(
            "INSERT INTO runs(run,audit,finished,outcome) VALUES ('old','{}',1,'cancelled')",
            [],
        )
    };
    let expired = || {
        db.query_one(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE finished=1)",
            [],
            |r| r.get::<_, bool>(0),
        )
    };
    age()?;
    let inputs = || -> Result<_> {
        let (policy, github, app) = Service::clients()?;
        let endpoint = Endpoint::fixture(HOST, policy.account, dir.path().join("review.sock"));
        let inputs = Loaded {
            policy,
            github,
            app,
            maintenance: Some(Maintenance {
                budget: Budget::validate_pinned(dir.path(), id)?,
                recover_after_reboot: Some(run),
            }),
            execution: None,
            execution_issue: Some(ExecutionIssue::Runtime),
        };
        Ok((inputs, endpoint))
    };

    let (withdrawn, endpoint) = inputs()?;
    assert!(
        Control::open_installed(withdrawn, endpoint, || anyhow::bail!("withdrawn"))
            .await
            .is_err()
    );
    assert!(expired()? && budget.pending()?.is_some());

    let (loaded, endpoint) = inputs()?;
    let lock = endpoint.socket.with_extension("lock");
    let service = Control::open_installed(loaded, endpoint, move || {
        ensure!(Lock::try_acquire(&lock)?.is_none(), "service lock missing");
        Ok(())
    })
    .await?;
    let state = &service.0.state;
    assert!(state.execution.is_none());
    assert!(!expired()? && budget.pending()?.is_none());
    age()?;
    state.maintain(None).await?;
    assert!(!expired()? && state.execution.is_none());
    age()?;
    db.execute(
        "UPDATE budget_identity SET id=?1",
        [Uuid::new_v4().to_string()],
    )?;
    assert!(state.maintain(None).await.is_err());
    assert!(expired()?);
    service.shutdown().await
}

async fn closed(mut stream: UnixStream) -> Result<()> {
    // Rejections must happen before the ordinary frame deadline.
    assert_eq!(timeout(SHORT / 2, stream.read(&mut [0])).await??, 0);
    Ok(())
}

#[tokio::test]
async fn enrollment_checks_both_local_accounts_before_reading_a_frame() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let account = Uuid::new_v4();
    let mut endpoint = Endpoint::fixture(HOST, account, dir.path().join("review.sock"));
    assert!(
        Registry::listen(endpoint.clone(), Uuid::new_v4(), HOST)
            .await
            .is_err()
    );
    assert!(
        Registry::listen(endpoint.clone(), account, "other.test")
            .await
            .is_err()
    );
    endpoint.assignment.review_uid ^= 1;
    assert!(Registry::listen(endpoint, account, HOST).await.is_err());

    let service = Service::open(ipc::uid() ^ 1).await?;
    let stream = ipc::connect(&service.endpoint.socket, ipc::uid()).await?;
    closed(stream).await?;
    service.control.shutdown().await
}

#[tokio::test]
async fn malformed_frames_and_mismatched_enrollments_do_not_register_a_peer() -> Result<()> {
    let service = Service::open(ipc::uid()).await?;
    let mut stale = service.hello(Purpose::Attach);
    stale.assignment.revision = Uuid::new_v4();
    let mut unknown = service.hello(Purpose::Attach);
    unknown.version += 1;
    let mut missing = service.hello(Purpose::Attach);
    missing.reviewer = Uuid::nil();
    for hello in [stale, unknown, missing] {
        closed(service.send(&hello).await?).await?;
    }
    let mut extra = serde_json::to_value(service.hello(Purpose::Attach))?;
    extra["unexpected"] = true.into();
    closed(service.send(&extra).await?).await?;
    for length in [0, u32::MAX] {
        let mut stream = ipc::connect(&service.endpoint.socket, ipc::uid()).await?;
        stream.write_u32(length).await?;
        closed(stream).await?;
    }
    let (_monitor, _peer) = service.attach().await?;
    service.control.shutdown().await
}

#[tokio::test]
async fn only_the_current_registration_and_process_can_open_a_browser() -> Result<()> {
    let service = Service::open(ipc::uid()).await?;
    let (monitor, original) = service.attach().await?;
    let link = original.0.link;
    closed(service.send(&service.hello(Purpose::Attach)).await?).await?;
    let registry = &service.control.0.state.links;
    let mut caller = ipc::peer(&monitor)?;
    caller.pid += 1;
    assert!(registry.lookup(service.reviewer, caller, link).is_err());
    let browser = |link| service.hello(Purpose::Browser { link });
    let mut foreign = browser(link);
    foreign.reviewer = Uuid::new_v4();
    closed(service.send(&foreign).await?).await?;
    assert!(registry.admits(&original));

    let authority = &service.control.0.state.authority;
    for _ in 0..32 {
        authority.begin(original.id())?;
    }
    assert!(authority.begin(original.id()).is_err());
    drop(monitor);
    timeout(SHORT, original.revoked()).await?;
    let (_monitor, current) = service.attach().await?;
    assert_ne!(original.id(), current.id());
    authority.begin(current.id())?;
    assert!(!registry.admits(&original));
    closed(service.send(&browser(link)).await?).await?;
    let mut browser = service.send(&browser(current.0.link)).await?;
    assert!(matches!(read(&mut browser, SHORT).await?, Welcome::Browser));
    write(
        &mut browser,
        &Request {
            post: false,
            path: "/".into(),
            headers: vec![
                ("sec-fetch-mode".into(), "navigate".into()),
                ("sec-fetch-dest".into(), "document".into()),
            ],
            body: String::new(),
        },
    )
    .await?;
    let response: Response = read(&mut browser, SHORT).await?;
    assert_eq!(response.status, 200);
    assert!(!response.continuation);
    let mut body = Vec::new();
    timeout(SHORT, browser.read_to_end(&mut body)).await??;
    assert!(!body.is_empty());
    assert_eq!(body.len(), response.length);
    service.control.shutdown().await
}

#[tokio::test]
async fn only_the_registered_run_can_stream_and_shutdown_closes_the_link() -> Result<()> {
    let service = Service::open(ipc::uid()).await?;
    let (monitor, peer) = service.attach().await?;
    let (channel, mut guest) = GuestPeer::attach().await;
    let channel = Arc::new(channel);
    peer.register(&channel)?;
    assert!(peer.register(&channel).is_err());
    let stream = |run| {
        service.hello(Purpose::Stream {
            link: peer.0.link,
            run,
        })
    };
    closed(service.send(&stream(Uuid::new_v4())).await?).await?;
    let mut app = service.send(&stream(channel.launch())).await?;
    guest.accept(1).await;
    assert!(matches!(read(&mut app, SHORT).await?, Welcome::Stream));

    timeout(SHORT, service.control.shutdown()).await??;
    assert!(!peer.active());
    closed(monitor).await?;
    closed(app).await
}
