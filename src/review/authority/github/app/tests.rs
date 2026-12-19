mod interrupt;

use super::*;
use crate::review::authority::{
    Authority, Browser, Inputs,
    https::fixture::{Seen, json, server},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hyper::{
    HeaderMap,
    header::{COOKIE, ORIGIN},
};
use serde_json::{Value, json as value};
use sha2::{Digest, Sha256};
use std::thread::JoinHandle;

const CLIENT: &str = "Iv1Fixture";
const CALLBACK: &str = "https://review.example.org/github/callback";
const PR_URL: &str = "https://api.github.com/repos/team/shop/pulls/42";
const SLUG: &str = "team/shop";
const TOKEN: &str = r#"{"access_token":"ghu_fixture","token_type":"bearer","scope":"","expires_in":28800,"refresh_token":"ghr_fixture","refresh_token_expires_in":15897600}"#;
const ACTOR: &str = r#"{"id":7,"login":"alice","email":"private@example.invalid"}"#;
const REPO: &str = r#"{"id":19,"full_name":"Team/Shop","private":true,"visibility":"private","default_branch":"main"}"#;
const ROLE: &str =
    r#"{"permission":"write","role_name":"maintain","user":{"id":7,"login":"Alice"}}"#;

fn policy() -> Policy {
    Policy {
        control: "review.example.org".into(),
        client_id: CLIENT.into(),
        account: Uuid::new_v4(),
        repository: 19,
        slug: SLUG.into(),
        reviewers: [7].into(),
        authors: [5].into(),
    }
}

fn app() -> Result<GitHubApp> {
    GitHubApp::new(&policy(), "test&only=secret+".into())
}

fn scripted(replies: Vec<String>) -> Result<(GitHubApp, JoinHandle<Result<Vec<Seen>>>)> {
    let (server, client) = server()?;
    let mut app = app()?;
    app.client = client;
    Ok((app, server.serve(replies)))
}

fn exchange() -> Exchange<'static> {
    Exchange {
        client_id: CLIENT,
        repository_id: 19,
        redirect_uri: CALLBACK,
        code: "fixture_code",
        code_verifier: "abcdefghijklmnopqrstuvwxyz1234567890_-ABCDE",
    }
}

fn access() -> Vec<String> {
    vec![json(ACTOR), json(REPO), json(ROLE)]
}

fn pull() -> Value {
    value!({
        "id":99, "number":42, "user":{"id":5}, "state":"open", "draft":false,
        "head":{"ref":"feature","repo":{"id":19,"full_name":"Team/Shop","private":true},"sha":"a".repeat(40)},
        "base":{"ref":"main","repo":{"id":19,"full_name":"Team/Shop","private":true},"sha":"b".repeat(40)},
        "body":"<untrusted>",
    })
}

fn review(id: u64) -> Value {
    value!({
        "id":id, "user":{"id":7}, "state":"APPROVED", "commit_id":"a".repeat(40),
        "submitted_at":"2026-12-01T00:00:00Z", "pull_request_url":PR_URL, "body":"<untrusted>",
    })
}

fn approved() -> Vec<String> {
    let mut responses = access();
    let mut earlier = review(452);
    earlier["state"] = value!("CHANGES_REQUESTED");
    earlier["submitted_at"] = value!("2026-11-30T23:59:59Z");
    responses.push(json(&pull().to_string()));
    // GitHub returns chronological order. Numeric IDs do not establish it.
    responses.push(json(&value!([earlier, review(91)]).to_string()));
    responses
}

fn headers(cookie: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(COOKIE, cookie.split(';').next().unwrap().parse().unwrap());
    h.insert(ORIGIN, "https://review.example.org".parse().unwrap());
    h
}

#[test]
fn oauth_pkce_and_fresh_authority_checks_over_verified_https() -> Result<()> {
    let mut replies = vec![json(TOKEN)];
    replies.extend(access());
    for _ in 0..5 {
        replies.extend(approved());
    }
    *replies.last_mut().unwrap() = json(
        &value!([review(91)])
            .to_string()
            .replace("APPROVED", "DISMISSED"),
    );
    let (github, calls) = scripted(replies)?;
    let service = Authority::new(policy(), github)?;
    let peer = Uuid::new_v4();
    let start = service.begin(peer)?;
    let (_, query) = start.destination.split_once("&state=").unwrap();
    let (state, challenge) = query.split_once("&code_challenge=").unwrap();
    let challenge = challenge
        .strip_suffix("&code_challenge_method=S256")
        .unwrap();
    let callback = format!("{CALLBACK}?code=fixture_code&state={state}");
    let initial = Browser {
        peer,
        headers: &headers(&start.set_cookie),
    };
    let login = service.callback(initial, &callback)?;
    assert!(service.callback(initial, &callback).is_err());
    let browser = Browser {
        peer,
        headers: &headers(&login.set_cookie),
    };
    let inputs = Inputs {
        image: "c".repeat(64),
        scope: "review-v1".into(),
    };
    let offer = service.inspect(browser, 42, &inputs)?;
    assert_eq!((offer.details.actor, offer.details.review_id), (7, 91));
    let (_, mut launch) = service.confirm(browser, offer.operation, true, &inputs)?;
    service.before_boot(&mut launch, peer, &inputs)?;
    service.recheck(&mut launch, peer, &inputs)?;
    assert!(launch.live());
    assert!(service.recheck(&mut launch, peer, &inputs).is_err());
    assert!(!launch.live());

    let calls = calls.join().unwrap()?;
    let oauth = &calls[0];
    assert_eq!(oauth.line, "POST /login/oauth/access_token HTTP/1.1");
    assert_eq!(oauth.sni, "github.com");
    assert_eq!(oauth.headers["host"], "github.com");
    assert_eq!(oauth.headers["accept"], "application/json");
    assert!(!oauth.headers.contains_key("authorization"));
    assert_eq!(
        oauth.headers["content-type"],
        "application/x-www-form-urlencoded"
    );
    let fields = std::str::from_utf8(&oauth.body)?;
    let verifier = fields.strip_prefix("client_id=Iv1Fixture&client_secret=test%26only%3Dsecret%2B&code=fixture_code&code_verifier=")
        .unwrap().strip_suffix("&redirect_uri=https%3A%2F%2Freview.example.org%2Fgithub%2Fcallback&repository_id=19").unwrap();
    assert_eq!(URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)), challenge);
    let paths = [
        "/user",
        "/repos/team/shop",
        "/repos/team/shop/collaborators/alice/permission",
        "/repos/team/shop/pulls/42",
        "/repos/team/shop/pulls/42/reviews?per_page=100",
    ];
    assert_eq!(calls.len(), 29);
    for (call, path) in calls[1..]
        .iter()
        .zip(paths[..3].iter().chain(paths.iter().cycle()))
    {
        assert_eq!(call.line, format!("GET {path} HTTP/1.1"));
        assert_eq!(call.sni, "api.github.com");
        assert_eq!(call.headers["host"], "api.github.com");
        assert_eq!(call.headers["x-github-api-version"], "2026-03-10");
        assert_eq!(call.headers["authorization"], "Bearer ghu_fixture");
        assert_eq!(call.headers["cache-control"], "no-cache, no-store");
        assert!(!call.headers.contains_key("cookie") && call.body.is_empty());
    }
    Ok(())
}

#[test]
fn reject_ambiguous_or_mismatched_oauth_without_reflecting_the_response() -> Result<()> {
    for secret in ["", "bad\nsecret", &"x".repeat(1025)] {
        assert!(GitHubApp::new(&policy(), secret.into()).is_err());
    }
    let invalid = [
        r#"{"error":"ghu_fixture","error_description":"do not reflect"}"#.to_string(),
        TOKEN.replace("ghu_fixture", "ghs_wrong_kind"),
        TOKEN.replace("ghu_fixture", "ghu_=="),
        TOKEN.replace("ghu_fixture", "ghu_data=more"),
        TOKEN.replace("ghr_fixture", "ghr_"),
        TOKEN.replace("ghu_fixture", "ghu_fixture\\r\\nX: injected"),
        TOKEN.replace("bearer", "basic"),
        TOKEN.replace("\"scope\":\"\"", "\"scope\":\"repo\""),
        TOKEN.replace("{", "{\"error\":\"ghu_fixture\","),
        TOKEN.replace("{", "{\"access_token\":\"ghu_second\","),
        TOKEN.replace("28800", "0"),
        format!("{TOKEN}{TOKEN}"),
    ];
    let mut replies: Vec<_> = invalid.iter().map(|body| json(body)).collect();
    replies.push(json(
        r#"{"access_token":"ghu_nonexpiring","token_type":"bearer","scope":""}"#,
    ));
    let (github, calls) = scripted(replies)?;
    for request in [
        Exchange {
            client_id: "another",
            ..exchange()
        },
        Exchange {
            redirect_uri: "https://review.example.org/github/callback?next=x",
            ..exchange()
        },
        Exchange {
            repository_id: 20,
            ..exchange()
        },
        Exchange {
            code_verifier: "abc",
            ..exchange()
        },
        Exchange {
            code: "bad&code=other",
            ..exchange()
        },
    ] {
        assert!(github.exchange(request).is_err());
    }
    for _ in &invalid {
        let error = github.exchange(exchange()).err().unwrap();
        assert_eq!(format!("{error:#}"), UNAVAILABLE);
    }
    github.exchange(exchange())?;
    assert_eq!(calls.join().unwrap()?.len(), invalid.len() + 1);
    Ok(())
}

#[test]
fn deny_wrong_user_role_repository_or_client_before_the_next_call() -> Result<()> {
    let mut replies = vec![json(TOKEN)];
    let actors = [
        ACTOR.replace("alice", "../root"),
        ACTOR.replace(":7", ":0"),
        ACTOR.replace(":7", ":7,\"id\":7"),
        ACTOR.replace(":7", ":7.0"),
        ACTOR.replace(":7", ":9007199254740992"),
        ACTOR.replace(":7", ":18446744073709551616"),
        "[7,\"alice\"]".into(),
    ];
    replies.extend(actors.iter().map(|bad| json(bad)));
    let repos = [
        REPO.replace(":19", ":20"),
        REPO.replace("Team/Shop", "Team/Other"),
        REPO.replace("true", "false"),
        REPO.replace("\"visibility\":\"private\"", "\"visibility\":\"internal\""),
    ];
    for bad in &repos {
        replies.extend([json(ACTOR), json(bad)]);
    }
    let permissions = [
        ROLE.replace("maintain", "write"),
        ROLE.replace("maintain", "custom"),
        ROLE.replace("write", "admin"),
        ROLE.replace(":7", ":8"),
        ROLE.replace("Alice", "Charlie"),
        ROLE.replace(":7", ":7,\"id\":8"),
        ROLE.replace("{\"id\":7,\"login\":\"Alice\"}", "[7,\"Alice\"]"),
    ];
    for bad in &permissions {
        replies.extend([json(ACTOR), json(REPO), json(bad)]);
    }
    replies.extend([
        json(ACTOR),
        json(REPO),
        json(&ROLE.replace("write", "admin").replace("maintain", "admin")),
    ]);
    let (github, calls) = scripted(replies)?;
    let user = github.exchange(exchange())?;
    assert!(github.access(&user, "other/shop", &|_| {}, None).is_err());
    let (unrelated, _) = scripted(vec![])?;
    assert!(unrelated.access(&user, SLUG, &|_| {}, None).is_err());
    for _ in 0..actors.len() + repos.len() + permissions.len() {
        assert!(github.access(&user, SLUG, &|_| {}, None).is_err());
    }
    assert_eq!(
        github.access(&user, SLUG, &|_| {}, None)?.role_name,
        "admin"
    );
    calls.join().unwrap()?;
    Ok(())
}

#[test]
fn require_complete_unique_chronological_named_reviews() -> Result<()> {
    let good = review(33);
    let mut earlier = review(34);
    earlier["submitted_at"] = value!("2026-11-30T00:00:00Z");
    let mut invalid = vec![
        value!([good, good]).to_string(),
        value!([good]).to_string().replace("/pulls/42", "/pulls/43"),
        value!([good, earlier]).to_string(),
        value!([review(0)]).to_string(),
        value!([good]).to_string().replace("APPROVED", "PENDING"),
        value!([good])
            .to_string()
            .replace("\"user\":{\"id\":7}", "\"user\":[7]"),
        value!([good])
            .to_string()
            .replace("\"id\":7", "\"id\":7,\"id\":7"),
        value!([good])
            .to_string()
            .replace("2026-12-01", "2026-02-30"),
        value!([good]).to_string().replace(&"a".repeat(40), "HEAD"),
    ];
    let mut list = (1..=100).map(review).collect::<Vec<_>>();
    let reviews = response::reviews(&serde_json::to_vec(&list)?, PR_URL)?;
    assert_eq!(reviews.len(), 100);
    list.push(review(101));
    invalid.push(value!(list).to_string());
    for (i, body) in invalid.into_iter().enumerate() {
        assert!(
            response::reviews(body.as_bytes(), PR_URL).is_err(),
            "case {i}"
        );
    }
    Ok(())
}

fn login(service: &mut Authority<GitHubApp>, peer: Uuid) -> Result<HeaderMap> {
    let start = service.begin(peer)?;
    let state = start
        .destination
        .split_once("&state=")
        .unwrap()
        .1
        .split('&')
        .next()
        .unwrap();
    let url = format!("{CALLBACK}?code=fixture_code&state={state}");
    let initial = Browser {
        peer,
        headers: &headers(&start.set_cookie),
    };
    let authenticated = service.callback(initial, &url)?;
    Ok(headers(&authenticated.set_cookie))
}

#[test]
fn changed_head_and_incomplete_reviews_close_the_other_sessions_launch() -> Result<()> {
    let mut replies = paired_replies();
    replies.extend(access());
    let mut changed = pull();
    changed["head"]["sha"] = value!("d".repeat(40));
    replies.push(json(&changed.to_string()));
    replies.push(json("[]").replace(
        "200 OK",
        "200 OK\r\nLink: <https://api.github.com/page2>; rel=next",
    ));
    let (github, calls) = scripted(replies)?;
    let mut service = Authority::new(policy(), github)?;
    let first = SignedIn::new(&mut service)?;
    let second = SignedIn::new(&mut service)?;
    let launch = first.serve(&mut service)?;
    assert!(service.inspect(second.browser(), 42, &inputs()).is_err());
    assert!(launch.revocation().ended());
    assert!(!launch.live());
    assert!(service.control_session(first.browser()).is_ok());
    assert!(service.control_session(second.browser()).is_ok());
    calls.join().unwrap()?;
    Ok(())
}

#[test]
fn deny_mismatched_pull_evidence_before_requesting_reviews() -> Result<()> {
    let bad = [
        ("/number", value!(43)),
        ("/draft", Value::Null),
        ("/id", value!(0)),
        ("/user/id", value!(-1)),
        ("/base/repo/private", value!(false)),
        ("/base/repo/full_name", value!("elsewhere/shop")),
        ("/head/repo/id", value!(20)),
        ("/head/repo", Value::Null),
        ("/head/sha", value!("0".repeat(40))),
    ];
    let mut replies = vec![json(TOKEN)];
    for (pointer, value) in &bad {
        let mut pr = pull();
        *pr.pointer_mut(pointer).unwrap() = value.clone();
        replies.push(json(&pr.to_string()));
    }
    let (github, calls) = scripted(replies)?;
    let user = github.exchange(exchange())?;
    for _ in &bad {
        assert!(github.pull(&user, SLUG, 42, &|_| {}, None).is_err());
    }
    let requests = calls.join().unwrap()?;
    assert!(
        requests[1..]
            .iter()
            .all(|request| request.line == "GET /repos/team/shop/pulls/42 HTTP/1.1")
    );
    Ok(())
}

fn paired_replies() -> Vec<String> {
    let mut replies = Vec::new();
    for _ in 0..2 {
        replies.push(json(TOKEN));
        replies.extend(access());
    }
    for _ in 0..4 {
        replies.extend(approved());
    }
    replies
}

fn inputs() -> Inputs {
    Inputs {
        image: "c".repeat(64),
        scope: "review-v1".into(),
    }
}

struct SignedIn {
    peer: Uuid,
    headers: HeaderMap,
}

impl SignedIn {
    fn new(authority: &mut Authority<GitHubApp>) -> Result<Self> {
        let peer = Uuid::new_v4();
        Ok(Self {
            peer,
            headers: login(authority, peer)?,
        })
    }
    fn browser(&self) -> Browser<'_> {
        Browser {
            peer: self.peer,
            headers: &self.headers,
        }
    }
    fn serve(
        &self,
        service: &mut Authority<GitHubApp>,
    ) -> Result<crate::review::authority::Launch> {
        let offer = service.inspect(self.browser(), 42, &inputs())?;
        let (_, mut launch) = service.confirm(self.browser(), offer.operation, true, &inputs())?;
        service.before_boot(&mut launch, self.peer, &inputs())?;
        service.recheck(&mut launch, self.peer, &inputs())?;
        assert!(launch.live());
        Ok(launch)
    }
}

#[test]
fn known_repository_or_role_loss_revokes_other_browsers_and_outstanding_offers() -> Result<()> {
    for denied in [
        vec![json(ACTOR), json(&REPO.replace("true", "false"))],
        vec![
            json(ACTOR),
            json(REPO),
            json(&ROLE.replace("maintain", "write")),
        ],
    ] {
        let mut replies = paired_replies();
        replies.extend(approved());
        replies.extend(denied);
        let (github, calls) = scripted(replies)?;
        let mut service = Authority::new(policy(), github)?;
        let first = SignedIn::new(&mut service)?;
        let second = SignedIn::new(&mut service)?;
        let launch = first.serve(&mut service)?;
        let pending = service.inspect(first.browser(), 42, &inputs())?;
        assert!(service.inspect(second.browser(), 42, &inputs()).is_err());
        assert!(launch.revocation().ended());
        assert!(!launch.live());
        assert!(service.control_session(first.browser()).is_err());
        assert!(service.control_session(second.browser()).is_err());
        assert!(
            service
                .confirm(first.browser(), pending.operation, true, &inputs())
                .is_err()
        );
        calls.join().unwrap()?;
    }
    Ok(())
}

#[test]
fn pull_change_withdraws_before_waiting_for_the_reviews_response() -> Result<()> {
    use crate::review::authority::Revocation;
    use std::{io::Write, sync::mpsc};
    let (server, client) = server()?;
    let mut github = app()?;
    github.client = client;
    let mut service = Authority::new(policy(), github)?;
    let (tx, rx) = mpsc::channel::<Revocation>();
    let calls = std::thread::spawn(move || -> Result<()> {
        let mut replies = paired_replies();
        replies.extend(access());
        let mut changed = pull();
        changed["head"]["sha"] = value!("d".repeat(40));
        replies.push(json(&changed.to_string()));
        for response in replies {
            let (_, mut stream) = server.receive()?;
            stream.write_all(response.as_bytes())?;
            stream.flush()?;
        }
        let (seen, mut stream) = server.receive()?;
        assert!(seen.line.contains("/reviews?per_page=100"));
        // This server never responds until the old approval has ended.
        assert!(rx.recv_timeout(Duration::from_secs(1))?.ended());
        stream.write_all(json("[]").as_bytes())?;
        stream.flush()?;
        Ok(())
    });
    let first = SignedIn::new(&mut service)?;
    let second = SignedIn::new(&mut service)?;
    let launch = first.serve(&mut service)?;
    tx.send(launch.revocation()).unwrap();
    assert!(service.inspect(second.browser(), 42, &inputs()).is_err());
    assert!(!launch.live());
    calls.join().unwrap()?;
    Ok(())
}

#[test]
fn contradictory_base_or_local_head_withdraws_every_pr_but_a_fork_does_not() -> Result<()> {
    for (field, value, fork) in [
        ("/base/repo/private", value!(false), false),
        ("/base/repo/id", value!(55), false),
        ("/head/repo/full_name", value!("team/renamed"), false),
        ("/head/repo/private", value!(false), false),
        ("/head/repo/id", value!(88), true),
        ("/head/repo", Value::Null, true),
    ] {
        let mut pr = pull();
        pr["number"] = value!(43);
        *pr.pointer_mut(field).unwrap() = value;
        let mut replies = paired_replies();
        replies.extend(access());
        replies.push(json(&pr.to_string()));
        let (github, calls) = scripted(replies)?;
        let mut service = Authority::new(policy(), github)?;
        let first = SignedIn::new(&mut service)?;
        let other = SignedIn::new(&mut service)?;
        let launch = first.serve(&mut service)?;
        assert!(service.inspect(other.browser(), 43, &inputs()).is_err());
        assert_eq!(launch.live(), fork);
        for user in [&first, &other] {
            assert_eq!(service.control_session(user.browser()).is_ok(), fork);
        }
        let requests = calls.join().unwrap()?;
        assert_eq!(
            requests.last().unwrap().line,
            "GET /repos/team/shop/pulls/43 HTTP/1.1"
        );
    }
    Ok(())
}

#[test]
fn installation_evidence_can_withdraw_but_never_authorize() -> Result<()> {
    use crate::review::installation::tests as installation;
    for reason in ["grant", "repository", "base", "head", "branch"] {
        let public = installation::REPO.replace("true", "false");
        let mut pr = pull();
        pr["title"] = value!("A private change");
        let mut records = vec![installation::issue("pull_requests")];
        match reason {
            "grant" => records[0] = records[0].replace(r#""id":19"#, r#""id":20"#),
            "repository" => records.push(json(&public)),
            _ => {
                records.push(json(installation::REPO));
                match reason {
                    "base" => pr["base"]["repo"]["private"] = value!(false),
                    "head" => pr["head"]["sha"] = value!("c".repeat(40)),
                    "branch" => pr["base"]["repo"]["default_branch"] = value!("next"),
                    _ => unreachable!(),
                }
                records.push(json(&value!([pr]).to_string()));
                if reason != "base" {
                    records.push(json(installation::REPO));
                }
            }
        }
        records.push(installation::REVOKED.into());
        let (app, requests) = installation::scripted(records)?;
        let (github, calls) = scripted(paired_replies())?;
        let mut policy = policy();
        let account = Uuid::from_u128(1);
        policy.account = account;
        let mut service = Authority::new(policy, github)?;
        let first = SignedIn::new(&mut service)?;
        let second = SignedIn::new(&mut service)?;
        let launch = first.serve(&mut service)?;
        let result = app.bind(&service)?.inbox(account);
        let session_valid = matches!(reason, "head" | "branch");
        assert_eq!(result.is_ok(), session_valid, "{reason}");
        assert!(!launch.live(), "{reason}");
        for user in [&first, &second] {
            assert_eq!(
                service.control_session(user.browser()).is_ok(),
                session_valid
            );
        }
        installation::verified(requests, "pull_requests")?;
        calls.join().unwrap()?;
    }
    Ok(())
}

#[test]
fn binding_an_installation_requires_matching_app_and_policy() -> Result<()> {
    use crate::review::installation::tests as installation;
    let (installation, calls) = installation::scripted(Vec::new())?;
    for field in ["account", "repository", "slug", "control", "client_id"] {
        let mut p = policy();
        p.account = Uuid::from_u128(1);
        match field {
            "account" => p.account = Uuid::from_u128(2),
            "repository" => p.repository += 1,
            "slug" => p.slug = "team/other".into(),
            "control" => p.control = "review.example.com".into(),
            "client_id" => p.client_id = "Iv1Other".into(),
            _ => unreachable!(),
        }
        let authority = Authority::new(p, app()?)?;
        assert!(installation.bind(&authority).is_err());
    }
    assert!(calls.join().unwrap()?.is_empty());
    Ok(())
}
