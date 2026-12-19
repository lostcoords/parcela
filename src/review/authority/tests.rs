mod concurrency;
use super::*;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hyper::header::{COOKIE, ORIGIN};
use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    io,
};

thread_local! {
    static TIME: Cell<u64> = const { Cell::new(1000) };
}

fn clock() -> io::Result<Duration> {
    Ok(Duration::from_secs(TIME.get()))
}

fn advance(seconds: u64) {
    TIME.set(TIME.get() + seconds);
}

const ORIGIN_URL: &str = "https://review.example.org";
const CALLBACK: &str = "https://review.example.org/github/callback";

#[derive(Default)]
struct Fake {
    exchange_count: Cell<usize>,
    pkce: RefCell<String>,
    exchange_error: bool,
    exchange_delay: u64,
    access: Option<fn(&mut Access)>,
    pull: Option<fn(&mut Pull)>,
    unavailable: bool,
    pull_error: bool,
    delay: u64,
    revoke: Option<Revocation>,
}

impl GitHub for Fake {
    type User = ();

    fn exchange(&self, request: Exchange<'_>) -> Result<()> {
        self.exchange_count.set(self.exchange_count.get() + 1);
        assert_eq!(request.client_id, "Iv1Fixture");
        assert_eq!(request.repository_id, 19);
        assert_eq!(request.redirect_uri, CALLBACK);
        assert_eq!(request.code, "ExampleCode");
        assert_eq!(request.code_verifier.len(), 43);
        *self.pkce.borrow_mut() = URL_SAFE_NO_PAD.encode(Sha256::digest(request.code_verifier));
        advance(self.exchange_delay);
        ensure!(!self.exchange_error, "sensitive_provider_response");
        Ok(())
    }

    fn access(
        &self,
        _: &(),
        slug: &str,
        _: Observer<'_>,
        _: Option<ReadLimit<'_>>,
    ) -> Result<Access> {
        assert_eq!(slug, "team/shop");
        ensure!(!self.unavailable, "sensitive_provider_response");
        let mut access = Access {
            actor: 7,
            permission_user: 7,
            role_name: "maintain".into(),
            repository: 19,
            slug: slug.into(),
            private: true,
            default_branch: "main".into(),
        };
        if let Some(change) = self.access {
            change(&mut access);
        }
        Ok(access)
    }

    fn pull(
        &self,
        _: &(),
        slug: &str,
        number: u64,
        _: Observer<'_>,
        _: Option<ReadLimit<'_>>,
    ) -> Result<Pull> {
        assert_eq!(slug, "team/shop");
        assert!(matches!(number, 42 | 43));
        advance(self.delay);
        if let Some(signal) = &self.revoke {
            signal.revoke();
        }
        ensure!(!self.pull_error, "sensitive_provider_response");
        let mut pull = Pull {
            id: 99,
            number,
            author: 5,
            open: true,
            draft: false,
            head_repository: 19,
            base_repository: 19,
            base_branch: "main".into(),
            head: "a".repeat(40),
            base: "b".repeat(40),
            complete: true,
            reviews: vec![Review {
                id: 91,
                actor: 7,
                state: "APPROVED".into(),
                commit: "a".repeat(40),
            }],
        };
        if let Some(change) = self.pull {
            change(&mut pull);
        }
        Ok(pull)
    }
}

fn policy() -> Policy {
    Policy {
        control: "review.example.org".into(),
        client_id: "Iv1Fixture".into(),
        account: Uuid::new_v4(),
        repository: 19,
        slug: "team/shop".into(),
        reviewers: BTreeSet::from([7, 9]),
        authors: BTreeSet::from([5, 7, 11]),
    }
}

fn inputs() -> Inputs {
    Inputs {
        image: "c".repeat(64),
        scope: "source-v3".into(),
    }
}

fn service() -> Authority<Fake> {
    TIME.set(1000);
    let mut service = Authority::new(policy(), Fake::default()).unwrap();
    service.now = clock;
    service
}

fn headers(cookie: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(COOKIE, cookie.split_once(';').unwrap().0.parse().unwrap());
    headers.insert(ORIGIN, ORIGIN_URL.parse().unwrap());
    headers
}

struct BrowserState {
    peer: Uuid,
    headers: HeaderMap,
}

impl BrowserState {
    fn browser(&self) -> Browser<'_> {
        Browser {
            peer: self.peer,
            headers: &self.headers,
        }
    }
}

fn begin(auth: &Authority<impl GitHub>, peer: Uuid) -> (BrowserState, String, String) {
    let redirect = auth.begin(peer).unwrap();
    assert!(
        redirect
            .set_cookie
            .ends_with("; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=300")
    );
    let prefix = "https://github.com/login/oauth/authorize?client_id=Iv1Fixture&redirect_uri=https%3A%2F%2Freview.example.org%2Fgithub%2Fcallback&state=";
    let (state, challenge) = redirect
        .destination
        .strip_prefix(prefix)
        .unwrap()
        .split_once("&code_challenge=")
        .unwrap();
    let challenge = challenge
        .strip_suffix("&code_challenge_method=S256")
        .unwrap();
    assert_eq!(challenge.len(), 43);
    assert!(!redirect.set_cookie.contains(state));
    let browser = BrowserState {
        peer,
        headers: headers(&redirect.set_cookie),
    };
    (
        browser,
        format!("{CALLBACK}?code=ExampleCode&state={state}"),
        challenge.into(),
    )
}

fn login(auth: &mut Authority<Fake>, peer: Uuid) -> (BrowserState, Login) {
    let (browser, url, challenge) = begin(auth, peer);
    let login = auth.callback(browser.browser(), &url).unwrap();
    assert_eq!(&*auth.client.pkce.borrow(), &challenge);
    assert!(
        login
            .set_cookie
            .ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=900")
    );
    assert!(auth.callback(browser.browser(), &url).is_err());
    (
        BrowserState {
            peer,
            headers: headers(&login.set_cookie),
        },
        login,
    )
}

fn approved(auth: &mut Authority<Fake>, b: &BrowserState) -> Result<Launch> {
    let offer = auth.inspect(b.browser(), 42, &inputs())?;
    let (approval, launch) = auth.confirm(b.browser(), offer.operation, true, &inputs())?;
    assert_eq!(approval.actor, offer.details.actor);
    assert_eq!(approval.repository, 19);
    assert_eq!(approval.head, offer.details.head);
    assert_eq!(approval.base, offer.details.base);
    assert_eq!(approval.image, inputs().image);
    assert_eq!(approval.run, launch.run());
    assert!(matches!(
        (approval.actor, launch.details().review_id),
        (7, 91) | (9, 92)
    ));
    assert_eq!(launch.peer(), b.peer);
    assert!(
        auth.confirm(b.browser(), offer.operation, true, &inputs())
            .is_err()
    );
    Ok(launch)
}

fn serving(auth: &mut Authority<Fake>, b: &BrowserState) -> Result<Launch> {
    let mut launch = approved(auth, b)?;
    assert!(!launch.live());
    auth.before_boot(&mut launch, b.peer, &inputs())?;
    assert!(!launch.live());
    auth.recheck(&mut launch, b.peer, &inputs())?;
    assert!(launch.live());
    Ok(launch)
}

#[test]
fn policy_pins_control_site_and_rejects_injected_query_fields() {
    for control in [
        "review.localhost",
        "127.0.0.1",
        "review.org:80",
        "review.org?x",
        "user@review.org",
        "review.org/hidden",
        "review.org.",
    ] {
        let bad = Policy {
            control: control.into(),
            ..policy()
        };
        assert!(Authority::new(bad, Fake::default()).is_err(), "{control}");
    }
    let bad = Policy {
        client_id: "app&redirect_uri=x".into(),
        ..policy()
    };
    assert!(Authority::new(bad, Fake::default()).is_err());
    let local = Policy {
        control: "review.localhost:20443".into(),
        ..policy()
    };
    assert!(Authority::local_fixture(local, Fake::default()).is_ok());
}

#[test]
fn callback_is_exact_bound_unique_and_short_lived() {
    let auth = service();
    let peer = Uuid::new_v4();
    let (b, url, _) = begin(&auth, peer);
    for bad in [
        url.replace("https:", "http:"),
        url.replace("review.example.org", "preview.example.org"),
        url.replace("callback", "callback/"),
        format!("{url}&code=again"),
        format!("{url}&state=again"),
        format!("{url}&next=elsewhere"),
        format!("{url}#fragment"),
        url.replace("code=", "code=%2F"),
    ] {
        assert!(auth.callback(b.browser(), &bad).is_err());
    }
    let (other, _, _) = begin(&auth, peer);
    assert!(auth.callback(other.browser(), &url).is_err());
    assert!(auth.callback(b.browser(), &url).is_err());
    let (mut b, url, _) = begin(&auth, peer);
    b.peer = Uuid::new_v4();
    assert!(auth.callback(b.browser(), &url).is_err());
    let (mut b, url, _) = begin(&auth, peer);
    b.headers.append(COOKIE, b.headers[COOKIE].clone());
    assert!(auth.callback(b.browser(), &url).is_err());
    let (b, url, _) = begin(&auth, peer);
    advance(300);
    assert!(auth.callback(b.browser(), &url).is_err());
    assert_eq!(auth.client.exchange_count.get(), 0);
}

#[test]
fn failed_or_delayed_exchange_consumes_the_challenge_and_redacts_provider_errors() {
    let mut auth = service();
    let (b, url, _) = begin(&auth, Uuid::new_v4());
    auth.client.exchange_error = true;
    let err = auth.callback(b.browser(), &url).err().unwrap();
    assert!(!format!("{err:#}").contains("sensitive_provider_response"));
    auth.client.exchange_error = false;
    assert!(auth.callback(b.browser(), &url).is_err());
    let (b, url, _) = begin(&auth, b.peer);
    auth.client.exchange_delay = 300;
    assert!(auth.callback(b.browser(), &url).is_err());
    assert!(auth.state().sessions.is_empty());
}

#[test]
fn membership_requires_private_pin_allowlisted_actor_and_exact_role() {
    let changes: &[fn(&mut Access)] = &[
        |a| a.private = false,
        |a| a.repository = 20,
        |a| a.slug = "org/shop".into(),
        |a| a.permission_user = 9,
        |a| {
            a.actor = 8;
            a.permission_user = 8;
        },
        |a| a.role_name = "write".into(),
        |a| a.role_name = "custom-maintainer".into(),
    ];
    for change in changes {
        let mut auth = service();
        let (b, url, _) = begin(&auth, Uuid::new_v4());
        auth.client.access = Some(*change);
        assert!(auth.callback(b.browser(), &url).is_err());
    }
    let mut auth = service();
    auth.client.access = Some(|a| a.role_name = "admin".into());
    let (b, _) = login(&mut auth, Uuid::new_v4());
    auth.client.access = Some(|a| {
        a.actor = 9;
        a.permission_user = 9;
    });
    assert!(auth.inspect(b.browser(), 42, &inputs()).is_err());
}

#[test]
fn changed_or_incomplete_approval_never_produces_a_budget_decision() -> Result<()> {
    let changes: &[fn(&mut Pull)] = &[
        |p| p.id += 1,
        |p| p.number += 1,
        |p| p.author = 7,
        |p| p.author = 11,
        |p| p.author = 17,
        |p| p.open = false,
        |p| p.draft = true,
        |p| p.head_repository = 20,
        |p| p.base_repository = 20,
        |p| p.base_branch = "other".into(),
        |p| p.base = "f".repeat(40),
        |p| {
            p.head = "d".repeat(40);
            p.reviews[0].commit = p.head.clone();
        },
        |p| p.complete = false,
        |p| p.reviews.clear(),
        |p| p.reviews[0].id += 1,
        |p| p.reviews[0].state = "DISMISSED".into(),
        |p| p.reviews[0].commit = "e".repeat(40),
        |p| {
            p.reviews.push(Review {
                id: 92,
                actor: 7,
                state: "CHANGES_REQUESTED".into(),
                commit: p.head.clone(),
            })
        },
    ];
    for (index, change) in changes.iter().enumerate() {
        let mut auth = service();
        let (b, _) = login(&mut auth, Uuid::new_v4());
        let offer = auth.inspect(b.browser(), 42, &inputs())?;
        auth.client.pull = Some(*change);
        assert!(
            auth.confirm(b.browser(), offer.operation, true, &inputs())
                .is_err(),
            "{index}"
        );
        auth.client.pull = None;
        assert!(
            auth.confirm(b.browser(), offer.operation, true, &inputs())
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn consent_requires_one_origin_one_browser_and_the_bound_operation() -> Result<()> {
    let mut auth = service();
    let (mut b, _) = login(&mut auth, Uuid::new_v4());
    let (other, _) = login(&mut auth, b.peer);
    let offer = auth.inspect(b.browser(), 42, &inputs())?;
    let confirm = |auth: &mut Authority<Fake>, b: Browser<'_>| {
        auth.confirm(b, offer.operation, true, &inputs())
    };
    assert!(confirm(&mut auth, other.browser()).is_err());
    assert!(
        confirm(
            &mut auth,
            Browser {
                peer: Uuid::new_v4(),
                ..b.browser()
            }
        )
        .is_err()
    );
    let valid = b.headers.clone();
    b.headers.remove(ORIGIN);
    assert!(confirm(&mut auth, b.browser()).is_err());
    b.headers.insert(ORIGIN, "https://app.example.org".parse()?);
    assert!(confirm(&mut auth, b.browser()).is_err());
    b.headers = valid.clone();
    b.headers.append(ORIGIN, ORIGIN_URL.parse()?);
    assert!(confirm(&mut auth, b.browser()).is_err());
    b.headers = valid.clone();
    b.headers.append(COOKIE, b.headers[COOKIE].clone());
    assert!(confirm(&mut auth, b.browser()).is_err());
    b.headers = valid;
    assert!(
        auth.confirm(b.browser(), offer.operation, false, &inputs())
            .is_err()
    );
    assert!(confirm(&mut auth, b.browser()).is_err());
    let first = auth.inspect(b.browser(), 42, &inputs())?;
    let second = auth.inspect(b.browser(), 42, &inputs())?;
    assert!(
        auth.confirm(b.browser(), first.operation, true, &inputs())
            .is_err()
    );
    let (accepted, _) = auth.confirm(b.browser(), second.operation, true, &inputs())?;
    assert_eq!(accepted.run, second.operation);
    Ok(())
}

#[test]
fn changed_image_source_policy_or_peer_blocks_boot_and_reuse() -> Result<()> {
    let mut auth = service();
    let (b, _) = login(&mut auth, Uuid::new_v4());
    for replacement in [
        Inputs {
            image: "d".repeat(64),
            ..inputs()
        },
        Inputs {
            scope: "broader-v2".into(),
            ..inputs()
        },
    ] {
        let offer = auth.inspect(b.browser(), 42, &inputs())?;
        assert!(
            auth.confirm(b.browser(), offer.operation, true, &replacement)
                .is_err()
        );
        let mut launch = approved(&mut auth, &b)?;
        assert!(auth.before_boot(&mut launch, b.peer, &replacement).is_err());
        assert!(auth.before_boot(&mut launch, b.peer, &inputs()).is_err());
    }
    let mut launch = approved(&mut auth, &b)?;
    assert!(
        auth.before_boot(&mut launch, Uuid::new_v4(), &inputs())
            .is_err()
    );
    let mut launch = approved(&mut auth, &b)?;
    assert!(auth.recheck(&mut launch, b.peer, &inputs()).is_err());
    let mut launch = approved(&mut auth, &b)?;
    auth.before_boot(&mut launch, b.peer, &inputs())?;
    assert!(auth.before_boot(&mut launch, b.peer, &inputs()).is_err());
    assert!(!launch.live());
    Ok(())
}

#[test]
fn provider_decision_is_required_before_boot_delivery_and_every_renewal() -> Result<()> {
    let mut auth = service();
    let (b, user) = login(&mut auth, Uuid::new_v4());
    let mut launch = approved(&mut auth, &b)?;
    assert_eq!(launch.session(), user.session);
    auth.client.pull = Some(|p| p.base = "e".repeat(40));
    assert!(auth.before_boot(&mut launch, b.peer, &inputs()).is_err());
    auth.client.pull = None;
    let mut launch = approved(&mut auth, &b)?;
    auth.before_boot(&mut launch, b.peer, &inputs())?;
    auth.client.pull = Some(|p| p.reviews[0].state = "DISMISSED".into());
    assert!(auth.recheck(&mut launch, b.peer, &inputs()).is_err());
    auth.client.pull = None;
    let mut launch = serving(&mut auth, &b)?;
    auth.client.access = Some(|a| a.role_name = "write".into());
    assert!(auth.recheck(&mut launch, b.peer, &inputs()).is_err());
    assert!(!launch.live());
    auth.client.access = None;
    assert!(auth.recheck(&mut launch, b.peer, &inputs()).is_err());
    assert!(user.revocation.ended());
    let (b, _) = login(&mut auth, b.peer);
    let mut launch = serving(&mut auth, &b)?;
    auth.client.unavailable = true;
    let err = auth.recheck(&mut launch, b.peer, &inputs()).unwrap_err();
    assert!(!format!("{err:#}").contains("sensitive_provider_response"));
    assert!(!launch.live());
    Ok(())
}

#[test]
fn a_slow_provider_and_late_attachment_share_the_same_boot_deadline() -> Result<()> {
    let mut auth = service();
    let (b, _) = login(&mut auth, Uuid::new_v4());
    let mut launch = approved(&mut auth, &b)?;
    assert_eq!(launch.boot_remaining(), None);
    let start = clock()?;
    auth.client.delay = 18;
    auth.before_boot(&mut launch, b.peer, &inputs())?;
    assert_eq!(launch.checked_at(), start);
    assert_eq!(launch.boot_remaining(), Some(Duration::from_secs(2)));
    advance(1);
    assert_eq!(launch.boot_remaining(), Some(Duration::from_secs(1)));
    advance(1);
    assert_eq!(launch.boot_remaining(), None);
    auth.client.delay = 0;
    assert!(auth.recheck(&mut launch, b.peer, &inputs()).is_err());
    assert!(!launch.live());
    Ok(())
}

#[test]
fn deadlines_start_before_the_provider_call_and_never_bridge_a_lapse() -> Result<()> {
    let mut auth = service();
    let (b, _) = login(&mut auth, Uuid::new_v4());
    let mut launch = serving(&mut auth, &b)?;
    let start = clock()?;
    auth.client.delay = 19;
    auth.recheck(&mut launch, b.peer, &inputs())?;
    assert_eq!(launch.checked_at(), start);
    assert_eq!(launch.valid_until(), start + CHECK);
    advance(1);
    assert!(!launch.live());
    auth.client.delay = 0;
    assert!(auth.recheck(&mut launch, b.peer, &inputs()).is_err());
    let mut launch = serving(&mut auth, &b)?;
    advance(16);
    auth.client.delay = 4;
    assert!(auth.recheck(&mut launch, b.peer, &inputs()).is_err());
    assert!(!launch.live());
    auth.client.delay = 20;
    assert!(auth.inspect(b.browser(), 42, &inputs()).is_err());
    Ok(())
}

#[test]
fn decision_session_and_guest_expire_independently_of_activity() -> Result<()> {
    let mut auth = service();
    let (b, user) = login(&mut auth, Uuid::new_v4());
    let offer = auth.inspect(b.browser(), 42, &inputs())?;
    advance(60);
    assert!(
        auth.confirm(b.browser(), offer.operation, true, &inputs())
            .is_err()
    );
    let mut launch = approved(&mut auth, &b)?;
    advance(60);
    assert!(auth.before_boot(&mut launch, b.peer, &inputs()).is_err());
    let mut launch = serving(&mut auth, &b)?;
    for _ in 0..29 {
        advance(10);
        auth.recheck(&mut launch, b.peer, &inputs())?;
    }
    assert_eq!(launch.valid_until(), clock()? + Duration::from_secs(10));
    advance(10);
    assert!(!launch.live());
    advance(470);
    let launch = serving(&mut auth, &b)?;
    assert_eq!(launch.valid_until(), user.expires_at);
    advance(10);
    assert!(!launch.live());
    auth.prune()?;
    assert!(user.revocation.ended());
    assert!(auth.inspect(b.browser(), 42, &inputs()).is_err());
    Ok(())
}

#[tokio::test]
async fn explicit_stop_logout_and_peer_loss_never_reopen_a_launch() -> Result<()> {
    let mut auth = service();
    let (b, user) = login(&mut auth, Uuid::new_v4());
    let mut launch = serving(&mut auth, &b)?;
    launch.stop();
    assert!(!launch.live());
    assert!(auth.recheck(&mut launch, b.peer, &inputs()).is_err());
    let launch = serving(&mut auth, &b)?;
    auth.logout(b.browser())?;
    tokio::time::timeout(Duration::from_secs(1), user.revocation.revoked()).await?;
    assert!(!launch.live());
    let (b, _) = login(&mut auth, b.peer);
    let (other, _) = login(&mut auth, Uuid::new_v4());
    let (pending, url, _) = begin(&auth, b.peer);
    let launch = serving(&mut auth, &b)?;
    auth.expire_peer(b.peer);
    assert!(!launch.live());
    assert!(auth.callback(pending.browser(), &url).is_err());
    assert!(auth.inspect(b.browser(), 42, &inputs()).is_err());
    assert!(auth.inspect(other.browser(), 42, &inputs()).is_ok());
    Ok(())
}

#[test]
fn stream_loss_during_an_outstanding_check_is_final() -> Result<()> {
    let mut auth = service();
    let (b, user) = login(&mut auth, Uuid::new_v4());
    let mut launch = serving(&mut auth, &b)?;
    auth.client.revoke = Some(user.revocation);
    assert!(auth.recheck(&mut launch, b.peer, &inputs()).is_err());
    assert!(!launch.live());
    assert!(auth.inspect(b.browser(), 42, &inputs()).is_err());
    Ok(())
}

#[test]
fn bounded_login_state_expires_and_service_restart_revokes_sessions() -> Result<()> {
    let mut auth = service();
    for _ in 0..32 {
        auth.begin(Uuid::new_v4())?;
    }
    assert!(auth.begin(Uuid::new_v4()).is_err());
    advance(300);
    let (b, _) = login(&mut auth, Uuid::new_v4());
    let launch = serving(&mut auth, &b)?;
    drop(auth);
    assert!(!launch.live());
    assert!(service().inspect(b.browser(), 42, &inputs()).is_err());
    Ok(())
}

#[test]
fn permission_loss_on_a_second_control_action_revokes_a_live_review() -> Result<()> {
    let mut auth = service();
    let (b, user) = login(&mut auth, Uuid::new_v4());
    let launch = serving(&mut auth, &b)?;
    auth.client.access = Some(|a| a.private = false);
    assert!(auth.inspect(b.browser(), 42, &inputs()).is_err());
    assert!(user.revocation.ended());
    assert!(!launch.live());
    Ok(())
}

#[test]
fn a_contradictory_inspection_closes_old_launches_even_after_restoration() -> Result<()> {
    let changes: &[fn(&mut Pull)] = &[
        |p| p.reviews[0].state = "DISMISSED".into(),
        |p| p.base = "d".repeat(40),
        |p| {
            p.head = "e".repeat(40);
            p.reviews[0].commit = p.head.clone();
        },
        |p| p.reviews[0].id += 1,
    ];
    for (index, change) in changes.iter().enumerate() {
        let mut auth = service();
        let (b, login_user) = login(&mut auth, Uuid::new_v4());
        let (other, _) = login(&mut auth, Uuid::new_v4());
        let mut launch = serving(&mut auth, &b)?;
        auth.client.pull = Some(*change);
        let _ = auth.inspect(other.browser(), 43, &inputs());
        assert!(launch.live(), "another PR affected launch");
        assert_eq!(
            auth.inspect(other.browser(), 42, &inputs()).is_ok(),
            index != 0
        );
        assert!(!launch.live(), "contradiction {index}");
        assert!(launch.revocation().ended());
        assert!(
            !login_user.revocation.ended(),
            "session should remain usable"
        );
        auth.client.pull = None;
        assert!(auth.recheck(&mut launch, b.peer, &inputs()).is_err());
        assert!(serving(&mut auth, &b)?.live());
    }
    Ok(())
}

#[test]
fn each_reviewers_approval_is_observed_even_when_the_other_is_still_valid() -> Result<()> {
    let mut auth = service();
    let (first, _) = login(&mut auth, Uuid::new_v4());
    let launch = serving(&mut auth, &first)?;
    auth.client.access = Some(|a| {
        a.actor = 9;
        a.permission_user = 9;
    });
    let (second, _) = login(&mut auth, Uuid::new_v4());
    fn add_approval(p: &mut Pull) {
        p.reviews.push(Review {
            id: 92,
            actor: 9,
            state: "APPROVED".into(),
            commit: p.head.clone(),
        });
    }
    auth.client.pull = Some(add_approval);
    let other = serving(&mut auth, &second)?;
    assert!(launch.live());
    auth.client.pull = Some(|p| {
        p.reviews[0].state = "DISMISSED".into();
        add_approval(p);
    });
    auth.inspect(second.browser(), 42, &inputs())?;
    assert!(other.live());
    assert!(!launch.live());
    Ok(())
}

#[test]
fn pending_consent_cannot_survive_an_observed_dismissal() -> Result<()> {
    let mut auth = service();
    let (first, _) = login(&mut auth, Uuid::new_v4());
    let (second, _) = login(&mut auth, Uuid::new_v4());
    let offer = auth.inspect(first.browser(), 42, &inputs())?;
    auth.client.pull = Some(|p| p.reviews[0].state = "DISMISSED".into());
    assert!(auth.inspect(second.browser(), 42, &inputs()).is_err());
    auth.client.pull = None;
    assert!(
        auth.confirm(first.browser(), offer.operation, true, &inputs())
            .is_err()
    );
    Ok(())
}

#[test]
fn stop_authority_uses_only_a_live_bound_control_session() -> Result<()> {
    let mut auth = service();
    let (mut browser, login) = login(&mut auth, Uuid::new_v4());
    auth.client.unavailable = true;
    assert_eq!(auth.control_session(browser.browser())?, login.session);
    assert!(
        auth.control_session(Browser {
            peer: Uuid::new_v4(),
            ..browser.browser()
        })
        .is_err()
    );
    browser.headers.remove(ORIGIN);
    assert!(auth.control_session(browser.browser()).is_err());
    browser.headers.insert(ORIGIN, ORIGIN_URL.parse()?);
    login.revocation.revoke();
    assert!(auth.control_session(browser.browser()).is_err());
    Ok(())
}

#[test]
fn successful_boot_check_cannot_reset_the_consent_clock() -> Result<()> {
    let mut auth = service();
    let (b, _) = login(&mut auth, Uuid::new_v4());
    let offer = auth.inspect(b.browser(), 42, &inputs())?;
    let start = clock()?;
    auth.client.delay = 10;
    let (decision, mut launch) = auth.confirm(b.browser(), offer.operation, true, &inputs())?;
    assert_eq!(decision.confirm_by, start + CONFIRM);
    assert_eq!(launch.confirm_by(), decision.confirm_by);
    auth.client.delay = 0;
    advance(45);
    auth.before_boot(&mut launch, b.peer, &inputs())?;
    assert!(launch.can_spawn());
    advance(5);
    assert!(!launch.can_spawn());
    // A guest actually started within consent still has time to attach.
    assert!(launch.boot_remaining().is_some());
    Ok(())
}

#[test]
fn a_delayed_provider_result_cannot_revive_a_stopped_or_superseded_guest() -> Result<()> {
    let mut auth = service();
    let (b, _) = login(&mut auth, Uuid::new_v4());
    let mut first = serving(&mut auth, &b)?;
    let mut other = serving(&mut auth, &b)?;
    let stale = auth.check(first.probe(b.peer)?, &inputs())?;
    let latest = auth.check(first.probe(b.peer)?, &inputs())?;
    assert!(first.apply(stale).is_err());
    first.apply(latest)?;
    let wrong = auth.check(first.probe(b.peer)?, &inputs())?;
    assert!(other.apply(wrong).is_err());
    let late = auth.check(first.probe(b.peer)?, &inputs())?;
    first.stop();
    assert!(first.apply(late).is_err());
    let expired = auth.check(other.probe(b.peer)?, &inputs())?;
    advance(20);
    assert!(other.apply(expired).is_err());
    Ok(())
}

#[test]
fn an_actual_provider_failure_still_withdraws_conflicting_pins_if_stop_races_it() -> Result<()> {
    let mut auth = service();
    let (first, _) = login(&mut auth, Uuid::new_v4());
    let (second, _) = login(&mut auth, Uuid::new_v4());
    let live = serving(&mut auth, &first)?;
    let mut pending = approved(&mut auth, &second)?;
    auth.client.revoke = Some(pending.revocation());
    auth.client.pull_error = true;
    let error = auth
        .before_boot(&mut pending, second.peer, &inputs())
        .unwrap_err();
    assert!(!format!("{error:#}").contains("sensitive_provider_response"));
    assert!(!live.live());
    Ok(())
}
