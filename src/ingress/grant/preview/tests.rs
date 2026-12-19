#[cfg(feature = "private-ingress")]
mod private;

use super::*;
use crate::ingress::lease::Reservation;
use http_body_util::Empty;

use tokio::{sync::watch, time::advance};

struct App(Uuid);
impl Backend for App {
    fn open(&self) -> crate::ingress::Opening<'_> {
        unreachable!()
    }
}
impl sealed::Guest for App {}
impl Guest for App {
    fn launch_id(&self) -> Uuid {
        self.0
    }
}
struct Fixture {
    _listener: watch::Sender<()>,
    claim: Claim,
    slot: Arc<Reservation>,
    owner: Preview,
    ticket: String,
}
impl Fixture {
    fn new() -> Result<Self> {
        let (tx, rx) = watch::channel(());
        let account = Uuid::new_v4();
        let slot = Arc::new(Reservation::new(account, rx));
        let id = Uuid::new_v4();
        let mut launch = Launch::local_fixture(id, Uuid::new_v4(), 23456)?;
        let claim = Claim {
            name: launch.name(),
            id,
            account,
            reservation: Arc::downgrade(&slot),
            purpose: None,
        };
        let check = launch.start_check()?;
        let (owner, ticket) = launch.ready(&claim, Arc::new(App(id)), check)?;
        Ok(Self {
            _listener: tx,
            claim,
            slot,
            owner,
            ticket: format!("ticket={}", ticket.into_form_value()),
        })
    }
}

fn form() -> Request<Payload> {
    Request::builder()
        .uri(PATH)
        .method(Method::POST)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::CONTENT_LENGTH, "71")
        .header(header::ORIGIN, "https://review.localhost:23456")
        .header("sec-fetch-site", "cross-site")
        .header("sec-fetch-mode", "navigate")
        .header("sec-fetch-dest", "document")
        .body(Empty::<Bytes>::new().map_err(|n| match n {}).boxed_unsync())
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn ticket_is_single_use_cross_site_and_only_for_a_pristine_host() -> Result<()> {
    let f = Fixture::new()?;
    let b = Fixture::new()?;
    let admission = &f.owner.admission;
    let grants = f.owner.lease.live_grants()?;
    assert!(admission.eligible(&form(), "127.0.0.1"));
    assert!(!admission.eligible(&form(), "127.0.0.2"));
    for (key, value) in [
        ("origin", "null"),
        ("origin", "https://review.localhost:23457"),
        ("sec-fetch-site", "same-origin"),
        ("sec-fetch-mode", "cors"),
        ("sec-fetch-dest", "iframe"),
        ("content-length", "72"),
        ("cookie", "prior=1"),
        ("authorization", "test"),
        ("transfer-encoding", "chunked"),
        ("expect", "100-continue"),
    ] {
        let mut changed = form();
        changed
            .headers_mut()
            .insert(key, HeaderValue::from_static(value));
        assert!(!admission.eligible(&changed, "127.0.0.1"), "{key}");
    }
    let mut changed = form();
    changed.headers_mut().append(
        "origin",
        HeaderValue::from_static("https://review.localhost:23456"),
    );
    assert!(!admission.eligible(&changed, "127.0.0.1"));
    changed.headers_mut().remove("origin");
    assert!(!admission.eligible(&changed, "127.0.0.1"));
    assert!(admission.redeem(grants, b.ticket.as_bytes()).is_err());
    let reply = admission.redeem(grants, f.ticket.as_bytes())?;
    assert_eq!(reply.status(), StatusCode::OK);
    assert!(!admission.eligible(&form(), "127.0.0.1"));
    assert!(admission.redeem(grants, f.ticket.as_bytes()).is_err());
    let value = reply.headers()[header::SET_COOKIE]
        .to_str()?
        .split(';')
        .next()
        .unwrap();
    let mut h = HeaderMap::new();
    h.insert(header::COOKIE, value.parse()?);
    assert!(grants.check(&h, "127.0.0.1").is_some());
    assert!(grants.check(&h, "127.0.0.2").is_none());
    assert!(
        b.owner
            .lease
            .live_grants()?
            .check(&h, "127.0.0.1")
            .is_none()
    );
    h.append(header::COOKIE, value.parse()?);
    assert!(grants.check(&h, "127.0.0.1").is_none());
    f.owner.withdraw().await?;
    assert!(f.slot.current().is_none());
    assert!(
        f.claim
            .bind(
                Publication {
                    run: 2,
                    revision: 1
                },
                Arc::new(App(f.claim.id)),
                Access::Local
            )
            .is_err()
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn late_verification_and_heartbeats_cannot_extend_access() -> Result<()> {
    let mut f = Fixture::new()?;
    let mut other = Fixture::new()?;
    let delayed = f.owner.start_check()?;
    let newer = f.owner.start_check()?;
    assert!(f.owner.verified(other.owner.start_check()?).is_err());
    assert!(f.owner.verified(delayed).is_err());
    for _ in 0..4 {
        advance(Duration::from_secs(4)).await;
        assert!(f.owner.heartbeat());
    }
    // The positive answer is already sixteen seconds old when received.
    f.owner.verified(newer)?;
    let pending = f.owner.start_check()?;
    advance(Duration::from_secs(4)).await;
    assert!(f.slot.current().is_none());
    assert!(!f.owner.heartbeat() && f.owner.verified(pending).is_err());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn regular_rechecks_never_extend_ticket_or_guest_deadlines() -> Result<()> {
    let mut f = Fixture::new()?;
    let mut missed = Fixture::new()?;
    for elapsed in (1..=299).step_by(2) {
        advance(Duration::from_secs(if elapsed == 1 { 1 } else { 2 })).await;
        if elapsed % 10 == 1 {
            let check = f.owner.start_check()?;
            f.owner.verified(check)?;
        }
        assert!(f.owner.heartbeat());
        if elapsed < 60 {
            if elapsed % 10 == 1 {
                let check = missed.owner.start_check()?;
                missed.owner.verified(check)?;
            }
            assert!(missed.owner.heartbeat());
            assert!(missed.owner.admission.eligible(&form(), "127.0.0.1"));
        }
        if elapsed == 59 {
            let grants = f.owner.lease.live_grants()?;
            f.owner.admission.redeem(grants, f.ticket.as_bytes())?;
        }
        if elapsed == 61 {
            assert!(!missed.owner.admission.eligible(&form(), "127.0.0.1"));
            assert!(!missed.owner.heartbeat());
            let check = missed.owner.start_check()?;
            assert!(missed.owner.verified(check).is_err());
        }
    }
    advance(Duration::from_secs(1)).await;
    assert!(!f.owner.heartbeat() && f.slot.current().is_none());
    Ok(())
}

#[tokio::test]
async fn cannot_attach_another_launch_even_with_the_right_reservation() -> Result<()> {
    let (_tx, rx) = watch::channel(());
    let account = Uuid::new_v4();
    let slot = Arc::new(Reservation::new(account, rx));
    let id = Uuid::new_v4();
    let mut launch = Launch::local_fixture(id, Uuid::new_v4(), 23456)?;
    let claim = Claim {
        name: launch.name(),
        id,
        account,
        reservation: Arc::downgrade(&slot),
        purpose: None,
    };
    let decision = launch.start_check()?;
    assert!(
        launch
            .ready(&claim, Arc::new(App(Uuid::new_v4())), decision)
            .is_err()
    );
    assert!(slot.current().is_none());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_control_deadline_can_only_shorten_a_provider_check() -> Result<()> {
    let mut f = Fixture::new()?;
    let now = crate::ingress::elapsed()?;
    let check = f.owner.start_check()?.cap_at(now).cap_at(Duration::MAX);
    assert!(f.owner.verified(check).is_err());
    let check = f.owner.start_check()?.cap_at(Duration::MAX);
    advance(CHECK).await;
    assert!(f.owner.verified(check).is_err());
    Ok(())
}
