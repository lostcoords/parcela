use super::*;
use crate::{
    ingress::{
        issuer::Certificates,
        tailnet::{self, Naming, TestOperator},
    },
    review::{control::Control, fixture},
};
use std::path::Path;
use uuid::Uuid;

const HOST: &str = "review.parcela.test";
const ZONE: &str = "apps.preview.test";

fn peer(n: u64) -> Peer {
    Peer {
        node: "mb".into(),
        user: 17,
        incarnation: NonZeroU64::new(n).unwrap(),
    }
}

fn visit() -> Request<Bytes> {
    Request::get("/acme/shop/pull/42")
        .header("sec-fetch-mode", "navigate")
        .header("sec-fetch-dest", "document")
        .body(Bytes::new())
        .unwrap()
}

#[test]
fn policy_bounds_allowed_nodes() {
    assert!(validate(&Allowed::new()).is_err());
    for node in ["", "not a node", "tskey-key", "node@personal", "../name"] {
        assert!(validate(&[(node.into(), NonZeroU64::MIN)].into()).is_err());
    }
    let mut set: Allowed = (0..32)
        .map(|n| (format!("device-{n}"), NonZeroU64::MIN))
        .collect();
    assert!(validate(&set).is_ok());
    set.insert("overflow".into(), NonZeroU64::MIN);
    assert!(validate(&set).is_err());
}

struct Site {
    bridge: Bridge,
    gateway: Arc<Gateway>,
    listener: Listener,
    _operator: TestOperator,
}

async fn site(dir: &Path) -> Result<Site> {
    let account = Uuid::from_u128(1);
    let endpoint = Endpoint::fixture(HOST, account, dir.join("review.sock"));
    let certs = Arc::new(Certificates::operator());
    let mut listener = Listener::new(
        tailnet::Device {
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
    let gateway = Arc::new(Gateway::open(endpoint.clone(), coverage.clone()).await?);
    let bridge = Bridge::new(endpoint, reviews, coverage)?;
    assert!(
        bridge
            .observe(&listener, &peer(1), |_| panic!("no policy loaded"))
            .is_none()
    );
    let allowed: Allowed = [("mb".into(), NonZeroU64::new(17).unwrap())].into();
    bridge.restore(allowed.clone())?;
    assert!(
        bridge
            .restore([("mb".into(), NonZeroU64::MIN)].into())
            .is_err()
    );
    bridge.restore(allowed)?;
    assert!(bridge.observe(&listener, &peer(1), |_| true).is_none());
    bridge.book.lock().unwrap().gateway = Arc::downgrade(&gateway);
    Ok(Site {
        bridge,
        gateway,
        listener,
        _operator: operator,
    })
}

#[tokio::test]
async fn only_the_current_monitored_peer_can_hold_a_link() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let site = site(dir.path()).await?;
    let observe =
        |peer: &Peer, present: bool| site.bridge.observe(&site.listener, peer, |_| present);
    for wrong in [
        Peer {
            user: 18,
            ..peer(1)
        },
        Peer {
            node: "other".into(),
            ..peer(1)
        },
    ] {
        assert!(
            site.bridge
                .observe(&site.listener, &wrong, |_| panic!("unassigned peer"))
                .is_none()
        );
    }
    assert!(observe(&peer(1), false).is_none());
    let first = observe(&peer(1), true).unwrap();
    assert!(Arc::ptr_eq(&first, &observe(&peer(1), true).unwrap()));
    let second = observe(&peer(2), true).unwrap();
    assert!(!first.owner.active());
    assert!(observe(&peer(1), true).is_none());
    assert!(observe(&peer(1), false).is_none());
    site.bridge.lost(&first);
    assert!(second.owner.active());
    site.bridge.lost(&second);
    assert!(!second.owner.active());
    assert!(observe(&peer(2), true).is_none(), "reused lost transport");
    let last = observe(&peer(3), true).unwrap();
    assert!(observe(&peer(3), false).is_none());
    assert!(!last.owner.active());
    assert!(observe(&peer(3), true).is_none());
    assert!(site.bridge.snapshot().is_empty());
    site.gateway.shutdown().await
}

async fn start(endpoint: &Endpoint) -> Result<(Control, fixture::Provider)> {
    let (policy, github, app, fixture) = fixture::provider(HOST)?;
    Ok((
        Control::open(policy, github, app, endpoint.clone(), None).await?,
        fixture,
    ))
}

#[tokio::test]
async fn replacing_the_service_issues_a_new_link_and_rejects_stale_callbacks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let site = site(dir.path()).await?;
    let observe = || {
        site.bridge
            .observe(&site.listener, &peer(1), |_| true)
            .unwrap()
    };
    let first = observe();
    assert!(
        !first
            .handle(first.owner.clone(), visit())
            .await
            .status()
            .is_success()
    );
    let (service, _provider) = start(&site.bridge.endpoint).await?;
    let (a, b) = tokio::join!(
        first.handle(first.owner.clone(), visit()),
        first.handle(first.owner.clone(), visit())
    );
    assert_eq!(a.status(), 200);
    assert_eq!(b.status(), 200);
    assert!(Arc::ptr_eq(&first, &observe()));
    service.shutdown().await?;
    timeout(Duration::from_secs(2), first.owner.revoked()).await?;
    drop(service);
    let (next, _fresh) = start(&site.bridge.endpoint).await?;
    let new = observe();
    assert_ne!(new.owner.id(), first.owner.id());
    assert!(
        !new.handle(first.owner.clone(), visit())
            .await
            .status()
            .is_success()
    );
    assert!(
        !first
            .handle(new.owner.clone(), visit())
            .await
            .status()
            .is_success()
    );
    assert_eq!(new.handle(new.owner.clone(), visit()).await.status(), 200);
    site.bridge.lost(&first);
    assert!(
        !new.owner.active(),
        "transport loss supersedes every service link"
    );
    assert!(
        site.bridge
            .observe(&site.listener, &peer(1), |_| true)
            .is_none()
    );
    next.shutdown().await?;
    site.gateway.shutdown().await
}
