use super::*;
use crate::ingress::{Access, Publication, lease::Reservation};
use http_body_util::{BodyExt, Empty};
use hyper::{body::Bytes, header};
use std::net::{Ipv4Addr, SocketAddrV4};
use tokio::{sync::watch, time::advance};

const NAME: &str = "preview.localhost";
const ORIGIN: &str = "https://preview.localhost:1443";

struct Fixture {
    _listener: watch::Sender<()>,
    grants: Grants,
    share: Pairing,
}

impl Fixture {
    fn new(seconds: u64) -> Self {
        let (tx, rx) = watch::channel(());
        let account = Uuid::new_v4();
        let registry = Reservation::new(account, rx);
        let lease = registry
            .bind(
                account,
                Publication {
                    run: 1,
                    revision: 3,
                },
                Arc::new(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 28173)),
                Access::Paired,
            )
            .unwrap();
        let grants = lease.live_grants().unwrap().clone();
        Self {
            _listener: tx,
            grants,
            share: lease.pairing(Duration::from_secs(seconds)).unwrap(),
        }
    }

    fn result(&self, request: &Request<Payload>, peer: &str) -> Reply {
        self.grants
            .consent(request, peer, NAME, 1443)
            .expect("expected a visitor response")
    }

    fn offer(&self) -> String {
        let reply = self.result(&navigation("/", None), "one");
        assert_eq!(reply.status(), StatusCode::FORBIDDEN);
        assert!(self.share.visitors().unwrap().is_empty());
        let pair = first_cookie(&reply);
        assert!(pair.starts_with(OFFER));
        pair
    }

    fn request(&self) -> (Uuid, String) {
        let offer = self.offer();
        let req = navigation(REQUEST, Some(&offer));
        assert_eq!(self.result(&req, "one").status(), StatusCode::ACCEPTED);
        let requests = self.share.visitors().unwrap();
        assert_eq!(requests.len(), 1);
        (requests[0].id, offer)
    }
}

fn navigation(path: &str, proof: Option<&str>) -> Request<Payload> {
    let mut builder = Request::builder()
        .uri(path)
        .header("sec-fetch-mode", "navigate")
        .header("sec-fetch-dest", "document");
    if let Some(proof) = proof {
        builder = builder
            .method(Method::POST)
            .header(header::COOKIE, proof)
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("sec-fetch-user", "?1")
            .header("sec-fetch-site", "same-origin");
    }
    builder
        .body(
            Empty::<Bytes>::new()
                .map_err(|never| match never {})
                .boxed_unsync(),
        )
        .unwrap()
}

fn first_cookie(reply: &Reply) -> String {
    reply.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split_once(';')
        .unwrap()
        .0
        .to_owned()
}

#[tokio::test(start_paused = true)]
async fn only_an_explicit_same_origin_top_level_post_can_request_access() {
    let f = Fixture::new(900);
    let proof = f.offer();
    for key in [
        "sec-fetch-dest",
        "sec-fetch-mode",
        "sec-fetch-user",
        "sec-fetch-site",
        "origin",
        "content-type",
    ] {
        let mut req = navigation(REQUEST, Some(&proof));
        req.headers_mut().remove(key);
        assert_eq!(f.result(&req, "one").status(), StatusCode::FORBIDDEN);
        let mut req = navigation(REQUEST, Some(&proof));
        req.headers_mut().append(key, "ambiguous".parse().unwrap());
        assert_eq!(f.result(&req, "one").status(), StatusCode::FORBIDDEN);
    }
    for (key, value) in [
        ("origin", "https://preview.localhost"),
        ("sec-fetch-site", "same-site"),
        ("sec-fetch-dest", "iframe"),
        ("sec-fetch-mode", "cors"),
    ] {
        let mut req = navigation(REQUEST, Some(&proof));
        req.headers_mut().insert(key, value.parse().unwrap());
        assert_eq!(f.result(&req, "one").status(), StatusCode::FORBIDDEN);
    }
    let mut duplicate = navigation(REQUEST, Some(&proof));
    duplicate
        .headers_mut()
        .append(header::COOKIE, proof.parse().unwrap());
    assert_eq!(f.result(&duplicate, "one").status(), StatusCode::FORBIDDEN);
    let request = navigation(REQUEST, Some(&proof));
    assert_eq!(f.result(&request, "other").status(), StatusCode::FORBIDDEN);
    assert!(f.share.visitors().unwrap().is_empty());
    assert_eq!(f.result(&request, "one").status(), StatusCode::ACCEPTED);
    assert_eq!(f.result(&request, "one").status(), StatusCode::FORBIDDEN);
    assert_eq!(f.share.visitors().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn redemption_belongs_to_one_live_peer_and_share_and_only_once() {
    let f = Fixture::new(8);
    let other = Fixture::new(8);
    let (id, offer) = f.request();
    assert!(other.share.approve(id).is_err());
    f.share.approve(id).unwrap();
    assert!(f.share.approve(id).is_err());
    let enter = navigation(ENTER, Some(&offer));
    assert_eq!(other.result(&enter, "one").status(), StatusCode::FORBIDDEN);
    assert_eq!(f.result(&enter, "two").status(), StatusCode::FORBIDDEN);
    advance(Duration::from_secs(4)).await;
    assert!(f.share.renew());
    let reply = f.result(&enter, "one");
    assert_eq!(reply.status(), StatusCode::SEE_OTHER);
    assert_eq!(f.result(&enter, "one").status(), StatusCode::FORBIDDEN);
    let mut app = navigation("/", None);
    app.headers_mut()
        .insert(header::COOKIE, first_cookie(&reply).parse().unwrap());
    assert!(other.grants.check(app.headers(), "one").is_none());
    assert!(f.grants.check(app.headers(), "two").is_none());
    assert!(f.grants.consent(&app, "one", NAME, 1443).is_none());
    let active = f.grants.check(app.headers(), "one").unwrap();
    advance(Duration::from_secs(4)).await;
    assert!(!active.live());
    assert!(!f.share.renew());
    assert!(f.grants.check(app.headers(), "one").is_none());
}

#[tokio::test(start_paused = true)]
async fn expired_requests_and_lost_listeners_cannot_be_approved() {
    let f = Fixture::new(600);
    let (id, proof) = f.request();
    for _ in 0..75 {
        advance(Duration::from_secs(4)).await;
        assert!(f.share.renew());
    }
    assert!(f.share.approve(id).is_err());
    assert_eq!(
        f.result(&navigation(ENTER, Some(&proof)), "one").status(),
        StatusCode::FORBIDDEN
    );
    let (id, _) = f.request();
    drop(f._listener);
    assert!(f.share.approve(id).is_err());
    assert!(!f.share.renew());
}

#[tokio::test]
async fn bounded_offers_are_scoped_to_peer_and_publication() {
    let f = Fixture::new(60);
    let request = navigation("/", None);
    for _ in 0..6 {
        assert!(
            f.result(&request, "one")
                .headers()
                .contains_key(header::SET_COOKIE)
        );
    }
    assert_eq!(
        f.result(&request, "one").status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert!(
        f.result(&request, "two")
            .headers()
            .contains_key(header::SET_COOKIE)
    );
    assert!(
        Fixture::new(60)
            .result(&request, "one")
            .headers()
            .contains_key(header::SET_COOKIE)
    );
    for n in 7..64 {
        assert!(
            f.result(&request, &n.to_string())
                .headers()
                .contains_key(header::SET_COOKIE)
        );
    }
    assert_eq!(
        f.result(&request, "last").status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert!(f.share.visitors().unwrap().is_empty());
}
