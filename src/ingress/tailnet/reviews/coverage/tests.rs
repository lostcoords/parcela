use super::*;
use crate::ingress::tailnet::{Device, Listener, Naming};
use rustls::{ClientConfig, pki_types::ServerName};
use std::{
    num::NonZeroU64,
    sync::atomic::{AtomicBool, Ordering},
};
use tokio::time::{advance, pause, resume};
use tokio_rustls::{TlsAcceptor, TlsConnector};

const CONTROL: &str = "review.control.test";
const ZONE: &str = "apps.preview.test";
const IP: &str = "100.64.0.1";
const V6: &str = "fd7a:115c:a1e0::1";

struct Fixture {
    device: Listener,
    site: Reviews,
    operator: TestOperator,
    certs: Arc<Certificates>,
}

impl Fixture {
    fn new() -> Result<Self> {
        Self::sites(CONTROL, Some(ZONE))
    }

    fn sites(control: &str, zone: Option<&str>) -> Result<Self> {
        let certs = Arc::new(Certificates::operator());
        let mut device = Listener::new(
            Device {
                tailnet: "private".into(),
                fqdn: "parcela-abcdefghij234567.tail-test.ts.net".into(),
                ips: vec![IP.parse()?, V6.parse()?],
            },
            Naming::Domains(HashMap::new()),
            certs.clone(),
            Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
        )?;
        let site = device.reviews(control, zone)?;
        Ok(Self {
            device,
            site,
            operator: TestOperator::new(control, zone.unwrap_or(ZONE))?,
            certs,
        })
    }

    fn approve(&self) -> Result<Reviewer> {
        self.site.approve(
            &self.device.peer("visitor", 12, NonZeroU64::MIN)?,
            Uuid::new_v4(),
        )
    }

    fn policy(&self) -> Result<Coverage> {
        self.operator.coverage(&self.site, self.certs.clone())
    }

    fn coverage(&self) -> Result<Coverage> {
        self.policy()?.with_test_dns(|_| vec![IP.parse().unwrap()])
    }

    async fn handshake(&self, name: &str) -> Result<Vec<u8>> {
        use rustls::pki_types::{CertificateDer, pem::PemObject};
        // Use the same exported root as the isolated browser, separate
        // from the resolver's in-memory trust store.
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from_pem_slice(
            self.operator.pem.as_bytes(),
        )?)?;
        let tls = &self.site.0.tls;
        let client = ClientConfig::builder_with_provider(tls.crypto_provider().clone())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let server = TlsAcceptor::from(tls.clone());
        let client = TlsConnector::from(Arc::new(client));
        let (one, two) = tokio::io::duplex(64 * 1024);
        let (_, tls) = tokio::try_join!(
            server.accept(one),
            client.connect(ServerName::try_from(name.to_owned())?, two)
        )?;
        Ok(tls.get_ref().1.peer_certificates().unwrap()[0].to_vec())
    }
}

async fn elapse(duration: Duration) {
    tokio::task::yield_now().await;
    pause();
    advance(duration).await;
    resume();
}

#[tokio::test]
async fn read_only_control_rejects_a_wildcard_policy_and_uses_just_its_exact_leaf() -> Result<()> {
    let f = Fixture::sites(CONTROL, None)?;
    assert!(f.policy().is_err());
    let coverage = f
        .site
        .coverage(
            f.certs.clone(),
            f.operator.control.clone(),
            None,
            f.operator.roots.clone(),
        )?
        .with_test_dns(|name| {
            assert_eq!(name, CONTROL);
            vec![IP.parse().unwrap()]
        })?;
    let _control = coverage.control().await?;
    f.handshake(CONTROL).await?;
    let reviewer = f.approve()?;
    assert!(reviewer.launch(Uuid::new_v4(), Uuid::new_v4()).is_err());
    assert!(f.handshake("test.apps.preview.test").await.is_err());
    let full = Fixture::new()?;
    assert!(
        full.site
            .coverage(
                full.certs.clone(),
                full.operator.control.clone(),
                None,
                full.operator.roots.clone(),
            )
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn wrong_resolver_scope_trust_or_unconfigured_name_fails_closed() -> Result<()> {
    let f = Fixture::new()?;
    let other = Fixture::new()?;
    assert!(f.operator.coverage(&f.site, other.certs.clone()).is_err());
    let wrong = f.operator.exact("another.control.test")?;
    for (control, previews) in [
        (wrong, f.operator.previews.clone()),
        (
            f.operator.control.clone(),
            f.operator.exact("app.apps.preview.test")?,
        ),
    ] {
        assert!(
            f.site
                .coverage(
                    f.certs.clone(),
                    control,
                    Some(previews),
                    f.operator.roots.clone()
                )
                .is_err()
        );
    }
    assert!(
        f.site
            .coverage(
                f.certs.clone(),
                f.operator.control.clone(),
                Some(f.operator.previews.clone()),
                RootCertStore::empty()
            )
            .is_err()
    );
    let wrong_roots = f
        .site
        .coverage(
            f.certs.clone(),
            f.operator.control.clone(),
            Some(f.operator.previews.clone()),
            other.operator.roots.clone(),
        )?
        .with_test_dns(|_| vec![IP.parse().unwrap()])?;
    assert!(wrong_roots.control().await.is_err());
    assert!(f.certs.get(CONTROL).is_none() && f.policy().is_err());
    let not_test = Fixture::sites("review.control.example", Some(ZONE))?;
    assert!(not_test.coverage().is_err());

    let policy = other.coverage()?;
    other.operator.write(
        &other.operator.control,
        &[CONTROL, "extra.control.test"],
        None,
    )?;
    assert!(policy.control().await.is_err());
    assert!(other.handshake(CONTROL).await.is_err());
    Ok(())
}

#[tokio::test]
async fn only_exact_nonempty_device_answers_and_one_wildcard_can_cover_a_run() -> Result<()> {
    let f = Fixture::new()?;
    let reviewer = f.approve()?;
    let answers = Arc::new(Mutex::new(vec![]));
    let dns = answers.clone();
    let coverage = f
        .policy()?
        .with_test_dns(move |_| dns.lock().unwrap().clone())?;
    for wrong in [
        vec![],
        vec!["100.64.0.2"],
        vec![IP, "127.0.0.1"],
        vec![V6, "192.0.2.1"],
        vec![IP; MAX_ANSWERS + 1],
    ] {
        *answers.lock().unwrap() = wrong.iter().map(|ip| ip.parse().unwrap()).collect();
        assert!(coverage.control().await.is_err());
        assert!(f.certs.get(CONTROL).is_none());
    }
    *answers.lock().unwrap() = vec![V6.parse()?, IP.parse()?];
    let control = coverage.control().await?;
    assert_eq!(control.name(), CONTROL);
    assert!(control.admits(&reviewer));
    assert!(coverage.control().await.is_err());
    let other = Fixture::new()?;
    let stranger = other.approve()?;
    assert!(!control.admits(&stranger));
    let run = Uuid::new_v4();
    let launch = reviewer.launch(run, Uuid::new_v4())?;
    let name = launch.name();
    assert!(coverage.launch(&reviewer, CONTROL, run).await.is_err());
    assert!(
        coverage
            .launch(&reviewer, &name, Uuid::new_v4())
            .await
            .is_err()
    );
    assert!(coverage.launch(&stranger, &name, run).await.is_err());
    // A child leaf is valid for the name, yet insufficient for preview policy.
    f.operator.write(&f.operator.previews, &[&name], None)?;
    assert!(coverage.launch(&reviewer, &name, run).await.is_err());
    assert!(f.certs.get(&name).is_none() && control.active());
    assert!(f.site.0.routes.entry(&name).is_none());
    Ok(())
}

#[tokio::test]
async fn rotation_uses_the_listener_cache_and_loss_only_retires_the_matching_preview() -> Result<()>
{
    let f = Fixture::new()?;
    let lost = Arc::new(AtomicBool::new(false));
    let dns = lost.clone();
    let coverage = f.policy()?.with_test_dns(move |host| {
        if host != CONTROL && dns.load(Ordering::Acquire) {
            vec![]
        } else {
            vec![IP.parse().unwrap()]
        }
    })?;
    let control = coverage.control().await?;
    let reviewer = f.approve()?;
    let run = Uuid::new_v4();
    let launch = reviewer.launch(run, Uuid::new_v4())?;
    let name = launch.name();
    let lease = coverage.launch(&reviewer, &name, run).await?;
    assert_eq!(lease.name(), name);
    assert!(lease.admits(&reviewer));
    assert_eq!(lease.0.slot.binding(), run);
    assert!(coverage.launch(&reviewer, &name, run).await.is_err());
    let trusted = f.handshake(CONTROL).await?;
    let first = f.handshake(&name).await?;
    assert_ne!(trusted, first);
    assert!(f.handshake("other.apps.preview.test").await.is_err());
    f.operator
        .write(&f.operator.previews, &["*.apps.preview.test"], None)?;
    // Control and preview renew independently. Advancing time again while
    // the control DNS worker is pending would also expire its lookup.
    let mut renewal = control.0.fresh.subscribe();
    elapse(REFRESH + POLL).await;
    timeout(TIMEOUT, async {
        while f.certs.get(&name).unwrap().cert[0].as_ref() == first {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert_ne!(first, f.handshake(&name).await?);
    timeout(TIMEOUT, renewal.changed()).await??;
    assert!(control.active());
    lost.store(true, Ordering::Release);
    elapse(REFRESH + POLL).await;
    timeout(TIMEOUT, lease.revoked()).await?;
    assert!(f.site.0.routes.entry(&name).is_none());
    assert!(f.handshake(&name).await.is_err());
    assert!(control.active());
    assert_eq!(trusted, f.handshake(CONTROL).await?);
    Ok(())
}

#[tokio::test]
async fn withdrawing_the_preview_keeps_the_trusted_control_site_online() -> Result<()> {
    let f = Fixture::new()?;
    let coverage = f.coverage()?;
    let control = coverage.control().await?;
    let reviewer = f.approve()?;
    let run = Uuid::new_v4();
    let launch = reviewer.launch(run, Uuid::new_v4())?;
    let name = launch.name();
    let preview = coverage.launch(&reviewer, &name, run).await?;
    let trusted = f.handshake(CONTROL).await?;
    assert_ne!(f.handshake(&name).await?, trusted);

    coverage.withdraw_test_preview()?;
    timeout(TIMEOUT, preview.revoked()).await?;
    assert!(!preview.active() && f.handshake(&name).await.is_err());
    assert!(control.admits(&reviewer));
    assert_eq!(f.handshake(CONTROL).await?, trusted);
    Ok(())
}

#[tokio::test]
async fn a_stale_lease_and_old_control_connection_cannot_follow_a_new_slot() -> Result<()> {
    let f = Fixture::new()?;
    let coverage = f.coverage()?;
    let first = coverage.control().await?;
    let _monitor = f.approve()?;
    let peer = f.device.peer("visitor", 12, NonZeroU64::MIN)?;
    let (browser, _permit) = f.site.admit(&peer).unwrap();
    assert!(first.admits(&browser));
    assert!(f.certs.remove(&first.0.slot));
    let current = coverage.control().await?;
    assert!(!first.active() && !current.admits(&browser));
    assert!(f.site.admit(&peer).is_none());
    let peer = f.device.peer("visitor", 12, NonZeroU64::MIN)?;
    assert!(f.site.admit(&peer).is_some());
    timeout(TIMEOUT, browser.revoked()).await?;
    drop(first);
    assert!(current.active());
    assert!(f.handshake(CONTROL).await.is_ok());
    drop(current);
    assert!(f.site.admit(&peer).is_none());
    assert!(f.handshake(CONTROL).await.is_err());
    Ok(())
}

#[tokio::test]
async fn dropping_control_withdraws_dependent_previews_and_keeps_unrelated_slots() -> Result<()> {
    let f = Fixture::new()?;
    let app = "unrelated.dev.test";
    let slot = f.certs.reserve(app, Uuid::new_v4())?;
    slot.load_operator(
        &f.operator.exact(app)?,
        &f.operator.roots,
        f.site.0.tls.crypto_provider(),
    )
    .await?;
    let coverage = f.coverage()?;
    let control = coverage.control().await?;
    let _approval = f.approve()?;
    let peer = f.device.peer("visitor", 12, NonZeroU64::MIN)?;
    let (reviewer, _permit) = f.site.admit(&peer).unwrap();
    let run = Uuid::new_v4();
    let launch = reviewer.launch(run, Uuid::new_v4())?;
    let name = launch.name();
    let preview = coverage.launch(&reviewer, &name, run).await?;
    assert!(preview.active() && reviewer.active());
    drop(control);
    assert!(!preview.active() && !reviewer.active());
    timeout(TIMEOUT, async {
        while f.site.0.routes.entry(&name).is_some() || f.certs.get(&name).is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(f.handshake(app).await.is_ok());
    Ok(())
}

#[tokio::test]
async fn aborted_and_overdue_workers_cannot_publish_into_a_replacement() -> Result<()> {
    for cancelled in [true, false] {
        let f = Fixture::new()?;
        let first = AtomicBool::new(true);
        let (start, mut started) = tokio::sync::mpsc::unbounded_channel();
        let (release, wait) = std::sync::mpsc::channel();
        let wait = Mutex::new(wait);
        let coverage = f.policy()?.with_test_dns(move |_| {
            if first.swap(false, Ordering::AcqRel) {
                let _ = start.send(());
                let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(8));
            }
            vec![IP.parse().unwrap()]
        })?;
        let task = {
            let coverage = coverage.clone();
            tokio::spawn(async move { coverage.control().await })
        };
        assert_eq!(timeout(TIMEOUT, started.recv()).await?, Some(()));
        if cancelled {
            task.abort();
            assert!(matches!(task.await, Err(error) if error.is_cancelled()));
        } else {
            elapse(TIMEOUT + POLL).await;
            assert!(task.await?.is_err());
        }
        assert!(f.certs.get(CONTROL).is_none());
        let live = coverage.control().await?;
        let key = f.certs.get(CONTROL).unwrap();
        release.send(())?;
        timeout(TIMEOUT, async {
            while coverage.0.workers.available_permits() != WORKERS {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(live.active() && Arc::ptr_eq(&key, &f.certs.get(CONTROL).unwrap()));
    }
    Ok(())
}

#[tokio::test]
async fn a_stalled_renewal_or_expired_leaf_cannot_restore_access() -> Result<()> {
    let f = Fixture::new()?;
    let coverage = f.coverage()?;
    let lease = coverage.control().await?;
    elapse(MAX_AGE + POLL).await;
    assert!(!lease.active());
    timeout(TIMEOUT, lease.revoked()).await?;
    drop(lease);
    f.operator.write(
        &f.operator.control,
        &[CONTROL],
        Some(Duration::from_secs(2)),
    )?;
    let short = coverage.control().await?;
    assert!(short.active());
    timeout(Duration::from_secs(4), short.revoked()).await?;
    assert!(!short.active());
    assert!(f.handshake(CONTROL).await.is_err());
    Ok(())
}
