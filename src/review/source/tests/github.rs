use super::*;
use crate::review::{
    authority::https::fixture::json as reply,
    installation::{
        Installation,
        tests::{REPO, REVOKED, issue, scripted, verified},
    },
};

fn commit(head: bool) -> Value {
    let id = json!({"name":"Test","email":"test@example.test","date":"1970-01-01T00:00:01Z"});
    let mut value = json!({"sha":BASE,"tree":{"sha":"4b825dc642cb6eb9a060e54bf8d69288fbee4904"},
        "author":id,"committer":id,"parents":[],"message":"private commit metadata\n",
        "verification":{"reason":"unsigned","payload":null,"signature":null}});
    if head {
        value["parents"] = json!([{"sha": BASE}]);
        value["tree"]["sha"] = json!(ROOT);
        value["sha"] = json!(HEAD);
    }
    value
}

fn database() -> Vec<Value> {
    vec![
        commit(false),
        commit(true),
        json!({"sha":ROOT,"truncated":false,"tree":[
            {"path":"lib.txt","mode":"100644","type":"blob","sha":TEXT},
            {"path":"lib","mode":"040000","type":"tree","sha":SUB}]}),
        json!({"sha":SUB,"truncated":false,"tree":[{"path":"run","mode":"100755","type":"blob","sha":BINARY}]}),
        json!({"sha":TEXT,"size":9,"content":"cmV2aWV3ZWQK\n","encoding":"base64"}),
        json!({"sha":BINARY,"size":3,"content":"wwD/\n","encoding":"base64"}),
    ]
}

fn replies(data: &[Value]) -> Vec<String> {
    let mut responses = vec![issue("contents"), reply(REPO)];
    responses.extend(data.iter().map(|record| reply(&record.to_string())));
    responses
}

fn stage<'a>(f: &'a mut Fixture, app: &Installation) -> Result<Prepared<'a>> {
    app.prepare(
        &f.manifest,
        &mut f.launch,
        &mut f.slot,
        &f.kernel,
        &f.initrd,
    )
}

#[test]
fn exact_repository_token_is_revoked_before_boot() -> Result<()> {
    let mut responses = replies(&database());
    responses.extend([reply(REPO), REVOKED.into()]);
    let (app, calls) = scripted(responses)?;
    let mut f = Fixture::new()?;
    let staged = app.prepare(
        &f.manifest,
        &mut f.launch,
        &mut f.slot,
        &f.kernel,
        &f.initrd,
    )?;
    let requests = verified(calls, "contents")?;
    assert_eq!(requests.len(), 10);
    for (index, (endpoint, id)) in [
        ("commits", BASE),
        ("commits", HEAD),
        ("trees", ROOT),
        ("trees", SUB),
        ("blobs", TEXT),
        ("blobs", BINARY),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            requests[index + 2].line,
            format!("GET /repos/team/shop/git/{endpoint}/{id} HTTP/1.1")
        );
    }
    verify_descriptor(
        staged.before_boot(&f.authority, f.peer)?.start()?.source(),
        BUNDLE,
    )
}

#[test]
fn provider_keeps_the_signature_continuation_line_in_the_object_id() -> Result<()> {
    let mut db = database();
    let payload = format!("tree {ROOT}\nparent {BASE}\n{AUTHOR}");
    let signature = "-----BEGIN PGP SIGNATURE-----\n\nfixture\n-----END PGP SIGNATURE-----\n";
    let canonical=payload.replace("\n\nprivate", "\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n fixture\n -----END PGP SIGNATURE-----\n \n\nprivate");
    let hash = git::oid(Kind::Commit, canonical.as_bytes());
    db[1]["sha"] = json!(hash);
    db[1]["verification"] = json!({"payload":payload,"signature":signature,"reason":"valid"});
    let mut responses = replies(&db);
    responses.extend([reply(REPO), REVOKED.into()]);
    let (app, calls) = scripted(responses)?;
    let mut f = Fixture::with(".", &hash, |_| {})?;
    let staged = app.prepare(
        &f.manifest,
        &mut f.launch,
        &mut f.slot,
        &f.kernel,
        &f.initrd,
    )?;
    verified(calls, "contents")?;
    verify_descriptor(
        staged.before_boot(&f.authority, f.peer)?.start()?.source(),
        BUNDLE,
    )
}

#[test]
fn changed_source_or_unconfirmed_revocation_never_yields_boot_handles() -> Result<()> {
    let cases = [
        (0, "/message", json!("private object changed")),
        (
            1,
            "/verification",
            json!({"payload":"hidden","signature":"broken","reason":"valid"}),
        ),
        (2, "/truncated", json!(true)),
        (2, "/tree/0/mode", json!("120000")),
        (2, "/tree/1/path", json!("lib/sub")),
        (3, "/tree/0/type", json!("commit")),
        (4, "/content", json!("b3ZlcndyaXRl")),
        (5, "/size", json!(1)),
    ];
    let mut responses = Vec::new();
    for (idx, path, value) in &cases {
        let mut db = database();
        *db[*idx].pointer_mut(path).unwrap() = value.clone();
        responses.extend(replies(&db[..=*idx]));
        responses.push(REVOKED.into());
    }
    responses.extend(replies(&database()));
    responses.extend([
        reply(REPO),
        reply(r#"{"error":"private provider message"}"#),
    ]);
    let (app, calls) = scripted(responses)?;
    for index in 0..=cases.len() {
        let mut f = Fixture::new()?;
        let error = stage(&mut f, &app)
            .err()
            .context("unexpected boot handles")?;
        let message = format!("{error:#}");
        for secret in [
            "private provider message",
            "private object changed",
            "ghs_disposable",
            "hidden",
        ] {
            assert!(!message.contains(secret));
        }
        if index == cases.len() {
            assert_eq!(message, "installation token revocation unconfirmed");
        }
        assert!(matches!(
            f.budget.pending()?.unwrap().phase,
            Phase::Reserved
        ));
        f.slot.cancel()?;
    }
    let requests = calls.join().unwrap()?;
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.line.starts_with("DELETE "))
            .count(),
        cases.len() + 1
    );
    Ok(())
}

#[test]
fn lost_approval_never_requests_an_installation_token() -> Result<()> {
    let (app, calls) = scripted(vec![])?;
    let mut f = Fixture::new()?;
    f.logout.revoke();
    let error = stage(&mut f, &app).err().unwrap();
    assert!(!format!("{error:#}").contains("installation"));
    assert!(calls.join().unwrap()?.is_empty());
    Ok(())
}
