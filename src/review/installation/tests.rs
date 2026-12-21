use super::*;
use crate::review::authority::https::fixture::{Seen, Server, json as reply, server};
use rustls::pki_types::PrivatePkcs8KeyDer;
use serde_json::Value;
use std::thread::JoinHandle;

pub(in crate::review) const REVOKED: &str = "HTTP/1.1 204 No Content\r\n\r\n";
pub(in crate::review) const REPO: &str =
    r#"{"id":19,"full_name":"Team/Shop","private":true,"visibility":"private"}"#;

fn policy() -> Reviewer {
    Reviewer {
        account: Uuid::from_u128(1),
        repository: 19,
        slug: "team/shop".into(),
        client_id: "Iv1Fixture".into(),
        control: "review.example.org".into(),
        reviewers: [7].into(),
        authors: [5].into(),
    }
}

fn grant(name: &str) -> Value {
    json!({
        "token":"ghs_disposable","expires_at":(OffsetDateTime::now_utc()+Duration::from_secs(3600)).format(&Rfc3339).unwrap(),
        "repository_selection":"selected","repositories":[serde_json::from_str::<Value>(REPO).unwrap()],
        "permissions":{"metadata":"read",(name):"read"}
    })
}

pub(in crate::review) fn issue(name: &str) -> String {
    created(grant(name))
}

fn created(value: Value) -> String {
    reply(&value.to_string()).replacen("200 OK", "201 Created", 1)
}

type Calls = JoinHandle<Result<Vec<Seen>>>;

pub(in crate::review) fn scripted(replies: Vec<String>) -> Result<(Installation, Calls)> {
    let (installation, server) = local()?;
    Ok((installation, server.serve(replies)))
}

pub(in crate::review) fn local() -> Result<(Installation, Server)> {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256)?;
    let mut installation = Installation::new(
        &policy(),
        23,
        PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
    )?;
    let (server, client) = server()?;
    installation.client = client;
    Ok((installation, server))
}

pub(in crate::review) fn verified(calls: Calls, purpose: &str) -> Result<Vec<Seen>> {
    let requests = calls.join().unwrap()?;
    let first = &requests[0];
    assert_eq!(
        first.line,
        "POST /app/installations/23/access_tokens HTTP/1.1"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&first.body)?,
        json!({"repository_ids":[19],"permissions":{(purpose):"read"}})
    );
    let jwt = first.headers["authorization"]
        .to_str()?
        .strip_prefix("Bearer ")
        .unwrap();
    let parts: Vec<_> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);
    assert_eq!(
        serde_json::from_slice::<Value>(&URL_SAFE_NO_PAD.decode(parts[0])?)?,
        json!({"alg":"RS256","typ":"JWT"})
    );
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1])?)?;
    assert_eq!(claims["iss"], "Iv1Fixture");
    assert_eq!(
        claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(),
        180
    );
    assert_eq!(
        requests.last().unwrap().line,
        "DELETE /installation/token HTTP/1.1"
    );
    for request in &requests[1..] {
        assert_eq!(request.sni, "api.github.com");
        assert_eq!(request.headers["authorization"], "Bearer ghs_disposable");
        assert!(request.body.is_empty());
    }
    Ok(requests)
}

fn entries() -> Value {
    let repo: Value = serde_json::from_str(REPO).unwrap();
    json!([{"number":42,"id":99,"user":{"id":5},"state":"open","title":"<script>plain text</script>","draft":false,
        "base":{"repo":repo,"ref":"main","sha":"b".repeat(40)},"head":{"repo":repo,"ref":"feature","sha":"a".repeat(40)},"html_url":"https://invalid.example/"}])
}

#[test]
fn listing_is_read_only_and_only_generates_pinned_links() -> Result<()> {
    let mut values = entries();
    for i in 0..3 {
        let mut e = values[0].clone();
        e["number"] = json!(43 + i);
        match i {
            0 => e["draft"] = json!(true),
            1 => e["head"]["repo"]["id"] = json!(22),
            _ => e["head"]["repo"] = Value::Null,
        };
        values.as_array_mut().unwrap().push(e);
    }
    let (app, calls) = scripted(vec![
        issue("pull_requests"),
        reply(REPO),
        reply(&values.to_string()),
        reply(REPO),
        REVOKED.into(),
    ])?;
    assert!(app.isolated().inbox(Uuid::new_v4()).is_err());
    let items = app.isolated().inbox(policy().account)?;
    assert_eq!(items.len(), 4);
    assert_eq!(items[0].github, "https://github.com/team/shop/pull/42");
    assert_eq!(
        items[0].review.as_deref(),
        Some("https://review.example.org/team/shop/pull/42")
    );
    assert!(items[1..].iter().all(|p| p.review.is_none()));
    let requests = verified(calls, "pull_requests")?;
    assert_eq!(
        requests[2].line,
        "GET /repos/team/shop/pulls?state=open&per_page=100 HTTP/1.1"
    );
    Ok(())
}

#[test]
fn uncertain_tokens_keep_only_the_failed_operation_through_context() -> Result<()> {
    let private = reply(r#"{"message":"private provider error"}"#);
    let (app, calls) = scripted(vec![
        private.clone(),
        created(json!({"missing": "private provider error"})),
        created(json!({"token": "invalid token"})),
        issue("contents"),
        reply(REPO),
        private,
    ])?;
    for issue in [
        TokenIssue::Issuance,
        TokenIssue::Issuance,
        TokenIssue::Issuance,
        TokenIssue::Revocation,
    ] {
        let failure = app
            .isolated()
            .with_token::<()>(
                Purpose::Source,
                Window::after(Duration::from_secs(5))?,
                |_| anyhow::bail!("discard this read error"),
            )
            .unwrap_err()
            .context("preflight");
        assert_eq!(failure.downcast_ref::<TokenIssue>(), Some(&issue));
        let expected = match issue {
            TokenIssue::Issuance => "preflight: installation token issuance unconfirmed",
            TokenIssue::Revocation => "preflight: installation token revocation unconfirmed",
        };
        assert_eq!(format!("{failure:#}"), expected);
    }
    let requests = calls.join().unwrap()?;
    assert!(requests[..4].iter().all(|r| r.line.starts_with("POST ")));
    assert_eq!(requests[4].line, "GET /repos/team/shop HTTP/1.1");
    assert_eq!(requests[5].line, "DELETE /installation/token HTTP/1.1");
    Ok(())
}

#[test]
fn out_of_scope_tokens_are_revoked_before_any_read() -> Result<()> {
    let mutate = [
        ("/permissions/metadata", json!("write")),
        ("/permissions/pull_requests", json!("write")),
        ("/repository_selection", json!("all")),
        ("/repositories/0/private", json!(false)),
        ("/repositories/0/id", json!(20)),
        ("/repositories/0/full_name", json!("team/fork")),
        ("/repositories", json!([])),
        ("/expires_at", json!("2020-01-01T00:00:00Z")),
        ("/expires_at", json!("2099-01-01T00:00:00Z")),
        (
            "/permissions",
            json!({"metadata":"read","contents":"read","pull_requests":"read"}),
        ),
        (
            "/permissions",
            json!({"metadata":"read","checks":"write","pull_requests":"read"}),
        ),
        ("/permissions", json!([null, "read", "read"])),
    ];
    let replies = mutate
        .iter()
        .flat_map(|(key, value)| {
            let mut scope = grant("pull_requests");
            *scope.pointer_mut(key).unwrap() = value.clone();
            [created(scope), REVOKED.into()]
        })
        .collect();
    let (app, calls) = scripted(replies)?;
    for _ in &mutate {
        let error = app.isolated().inbox(policy().account).err().unwrap();
        assert_eq!(format!("{error:#}"), INVALID);
    }
    let records = calls.join().unwrap()?;
    let (pairs, remainder) = records.as_chunks::<2>();
    assert!(remainder.is_empty());
    for [create, revoke] in pairs {
        assert!(create.line.starts_with("POST "));
        assert_eq!(revoke.line, "DELETE /installation/token HTTP/1.1");
    }
    Ok(())
}

#[test]
fn private_repo_drift_malformed_list_and_revocation_failure_discard_all_data() -> Result<()> {
    let value = entries();
    let listed = reply(&value.to_string());
    let public = reply(&REPO.replace("true", "false"));
    let duplicate = reply(&json!([value[0], value[0]]).to_string());
    let refused = reply(r#"{"message":"private error"}"#);
    for (steps, error) in [
        (vec![public.clone(), REVOKED.into()], INVALID),
        (
            vec![reply(REPO), duplicate, REVOKED.into()],
            "incomplete private review inbox",
        ),
        (
            vec![reply(REPO), listed.clone(), public, REVOKED.into()],
            INVALID,
        ),
        (
            vec![reply(REPO), listed, reply(REPO), refused],
            "installation token revocation unconfirmed",
        ),
    ] {
        let replies = std::iter::once(issue("pull_requests"))
            .chain(steps)
            .collect();
        let (app, calls) = scripted(replies)?;
        let reason = app.isolated().inbox(policy().account).err().unwrap();
        assert_eq!(format!("{reason:#}"), error);
        verified(calls, "pull_requests")?;
    }
    Ok(())
}

/// Read a known PR and its review evidence in the explicitly consented
/// fixture. Installation evidence cannot create a reviewer session.
pub(in crate::review) fn observation(
    app: &Installation,
    number: u64,
) -> Result<(Vec<u8>, Vec<u8>)> {
    app.isolated().with_token(
        Purpose::Inbox,
        Window::after(Duration::from_secs(12))?,
        |access| {
            let path = format!("/pulls/{number}");
            let pr = access.get(&path, 1 << 20)?;
            let reviews = access.get(&format!("{path}/reviews?per_page=100"), 8 << 20)?;
            Ok((pr, reviews))
        },
    )
}
