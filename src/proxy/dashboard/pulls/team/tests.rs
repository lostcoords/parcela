use super::super::admission_tests::team_fixture;
use super::*;
use std::time::SystemTime;

fn fixture() -> (tempfile::TempDir, Service, Value) {
    let (temp, policy, listing) = team_fixture();
    let svc = Service {
        policy,
        config: Config {
            host: "team.example.org".into(),
            client_id: "Iv1.test".into(),
            client_secret: "never-display".into(),
            capacity: 1,
            publish_links: false,
        },
        journal: temp.path().join("checks"),
        logins: Mutex::default(),
        queue: Mutex::default(),
    };
    svc.queue.lock().unwrap().refresh(Some(listing.clone()));
    (temp, svc, listing)
}

fn grant(svc: &Service, actor: u64) -> String {
    svc.logins
        .lock()
        .unwrap()
        .finish(Arc::new(Viewer {
            actor,
            secret: "ghu_fixture".into(),
            revoked: false.into(),
            expires: SystemTime::now() + Duration::from_secs(500),
            check: None,
        }))
        .unwrap()
}

fn send(svc: &Service, session: &str, method: &str, path: &str) -> (u16, Value) {
    let req = Request {
        session: session.to_owned(),
        path: path.to_owned(),
        method: method.to_owned(),
        ..Default::default()
    };
    let (code, _, bytes) = svc.handle(&req).unwrap_or_else(Response::denied).reply;
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(!text.contains("ghu_fixture") && !text.contains("never-display"));
    (code, serde_json::from_slice(&bytes).unwrap())
}

#[test]
fn unauthenticated_shell_never_exposes_project_data() {
    let (tmp, svc, _) = fixture();
    for path in ["/", "/other/slug/pull/100", "/acme/shop/pull/9"] {
        let request = Request {
            method: "GET".into(),
            path: path.into(),
            ..Default::default()
        };
        let response = svc.handle(&request).unwrap();
        assert_eq!(response.reply.0, 200);
        assert!(
            !String::from_utf8(response.reply.2)
                .unwrap()
                .contains("acme")
        );
    }
    for path in ["/api", "/api/9?job=123", "/dashboard", "/_parcela/"] {
        assert_eq!(send(&svc, "", "GET", path).0, 401);
    }
    assert!(!tmp.path().join("calls").exists());
    let spoof = grant(&svc, 7);
    assert_eq!(send(&svc, &spoof, "GET", "/api").0, 401);
    assert!(svc.logins.lock().unwrap().get(&spoof).is_none());
}

#[test]
fn pending_access_has_a_stable_identity_until_replaced_or_denied() {
    let (_tmp, svc, _) = fixture();
    let owner = grant(&svc, 45);
    let first = grant(&svc, 45);
    let second = grant(&svc, 45);
    let ask = format!("/api/9?request={}", "b".repeat(40));
    let post = |k: &str, url: &str| send(&svc, k, "POST", url).0;
    let view = |k: &str| send(&svc, k, "GET", "/api").1["pulls"][0].clone();
    assert_eq!(post(&first, &ask), 200);
    let original = view(&owner);
    let id = original["request_id"].as_str().unwrap();
    assert_eq!(original["own_request"], false);
    assert_eq!(post(&first, &ask), 200);
    assert_eq!(view(&first)["request_id"], id);
    assert_eq!(view(&first)["own_request"], true);
    assert_eq!(post(&second, &ask), 409);
    let withdraw = format!("/api/9?withdraw={id}");
    assert_eq!(post(&second, &withdraw), 404);
    assert_eq!(post(&first, &withdraw), 200);
    assert_eq!(post(&second, &ask), 200);
    assert_eq!(post(&owner, &format!("/api/9?deny={id}")), 404);
    let replacement = view(&owner);
    let current = replacement["request_id"].as_str().unwrap();
    assert_ne!(id, current);
    assert_eq!(post(&owner, &format!("/api/9?deny={current}")), 200);
    assert!(view(&owner)["requested"].is_null());
}

#[test]
fn one_room_per_pull_and_no_transfer_to_a_new_push_or_browser() {
    let (_tmp, svc, mut listing) = fixture();
    let owner = grant(&svc, 45);
    let other = grant(&svc, 45);
    let inspect = format!("/api/9?inspect=9&head={}", "b".repeat(40));
    let post = |k: &str, url: &str| send(&svc, k, "POST", url);
    let get = |k: &str, url: &str| send(&svc, k, "GET", url);
    assert_eq!(get(&owner, "/api").1["pulls"][0]["number"], 9);
    assert_eq!(
        post(&other, &format!("/api/9?request={}", "b".repeat(40))).0,
        200
    );
    assert_eq!(get(&owner, "/api").1["pulls"][0]["requested"], 45);
    let (code, b) = post(&owner, &inspect);
    assert_eq!(code, 202, "{b}");
    let poll = format!("/api/9?job={}", b["job"].as_str().unwrap());
    assert_eq!(get(&other, &poll).0, 404);
    assert_eq!(
        post(&owner, &inspect.replace("inspect=9", "inspect=10")).0,
        404
    );
    assert_eq!(post(&other, &inspect).0, 409);
    let mut data = Value::Null;
    for _ in 0..50 {
        let (code, result) = get(&owner, &poll);
        if code == 200 {
            data = result;
            break;
        }
        assert_eq!(code, 202, "{result}");
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(data["reviewer"], 45);
    let ticket = data["ticket"].as_str().unwrap();
    let cancel = format!("/api/9?cancel={ticket}");
    assert_eq!(post(&other, &cancel).0, 404);
    assert_eq!(post(&owner, &format!("/api/9?capture={ticket}")).0, 404);
    svc.queue.lock().unwrap().refresh(Some(listing.clone()));
    assert_eq!(post(&other, &inspect).0, 409);
    listing["pulls"][0]["head_sha"] = json!("d".repeat(40));
    svc.queue.lock().unwrap().refresh(Some(listing));
    assert_eq!(post(&owner, &cancel).0, 404);
    assert_eq!(post(&owner, &inspect).0, 404);
    assert!(get(&owner, "/api").1["pulls"][0]["requested"].is_null());
    assert_eq!(post(&owner, "/logout").0, 200);
    assert_eq!(get(&owner, "/api").0, 401);
    svc.queue.lock().unwrap().refresh(None);
    assert_eq!(get(&other, "/api").0, 503);
}

#[test]
#[ignore = "requires PARCELA_TEST_REVIEW_IMAGE and offline KVM"]
fn team_guest() {
    use std::{env, os::unix::fs::PermissionsExt, process::Command};
    const CHILD: &str = "PARCELA_TEST_TEAM_CHILD";
    let image = std::path::absolute(env::var_os("PARCELA_TEST_REVIEW_IMAGE").unwrap()).unwrap();
    if env::var_os(CHILD).is_none() {
        let sandbox = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let policy = sandbox.path().join("policy.yaml");
        let mut child = Command::new(env::current_exe().unwrap());
        let name = module_path!().split_once("::").unwrap().1;
        child
            .args([
                "--ignored",
                "--exact",
                "--nocapture",
                &format!("{name}::team_guest"),
            ])
            .env_clear()
            .current_dir(sandbox.path())
            .env("HOME", sandbox.path())
            .env("PATH", "/usr/bin:/bin")
            .env("PARCELA_CONFIG", &policy)
            .env(CHILD, "1")
            .env("PARCELA_TEST_REVIEW_IMAGE", image);
        if let Some(usr) = env::var_os("PARCELA_TEST_QEMU_USR") {
            child.env("PARCELA_TEST_QEMU_USR", std::path::absolute(usr).unwrap());
        }
        assert!(child.status().unwrap().success() && policy.is_file());
        return;
    }

    let (tmp, mut svc, _) = fixture();
    let policy = env::current_dir().unwrap().join("policy.yaml");
    assert_eq!(crate::state::host::path().unwrap(), policy);
    assert!(!policy.exists());
    svc.policy.review_image = Some(image);
    private::write_json(&policy, &json!({"github":svc.policy})).unwrap();
    let owner = grant(&svc, 45);
    let other = grant(&svc, 45);
    let post = |session: &str, query: &str| send(&svc, session, "POST", &format!("/api/9?{query}"));
    let request = |session: &str, query: &str| {
        svc.handle(&Request {
            session: session.into(),
            method: "GET".into(),
            path: format!("/api/9?{query}"),
            ..Default::default()
        })
        .unwrap()
        .reply
    };
    let job = |data: &Value| {
        let query = format!("job={}", data["job"].as_str().unwrap());
        let start = Instant::now();
        loop {
            let (code, mime, bytes) = request(&owner, &query);
            if code == 200 {
                return (mime, bytes);
            }
            assert_eq!(code, 202, "{}", String::from_utf8_lossy(&bytes));
            assert!(start.elapsed() < Duration::from_secs(150));
            thread::sleep(Duration::from_millis(200));
        }
    };
    let head = "b".repeat(40);
    let (_, bytes) = job(&post(&owner, &format!("inspect=9&head={head}")).1);
    let plan: Value = serde_json::from_slice(&bytes).unwrap();
    let (_, run) = post(
        &owner,
        &format!("interact={}", plan["ticket"].as_str().unwrap()),
    );
    let id = run["job"].as_str().unwrap();
    let (mime, frame) = job(&run);
    assert_eq!(mime, "application/octet-stream");
    assert_eq!(&frame[1000000..1000004], &[20, 100, 150, 255]);
    let observe = format!("observe={id}");
    assert_ne!(request(&other, &observe).0, 200);
    let ask = |k: &str| {
        assert_eq!(post(k, &format!("request={head}")).0, 200);
        send(&svc, &owner, "GET", "/api").1["pulls"][0]["request_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let replaced = grant(&svc, 45);
    let stale = ask(&replaced);
    assert_eq!(post(&replaced, &format!("withdraw={stale}")).0, 200);
    let current = ask(&other);
    assert_ne!(post(&owner, &format!("allow={stale}&run={id}")).0, 200);
    assert_eq!(post(&owner, &format!("allow={current}&run={id}")).0, 200);
    assert_eq!(request(&other, &observe).2, frame);
    let next_request = ask(&replaced);
    assert_ne!(
        post(&owner, &format!("allow={next_request}&run={id}")).0,
        200
    );
    assert_eq!(post(&owner, &format!("deny={next_request}")).0, 200);
    assert_eq!(request(&other, &observe).2, frame);
    assert_eq!(post(&owner, &format!("revoke={current}&run={id}")).0, 200);
    assert_ne!(request(&other, &observe).0, 200);
    let renewed = ask(&other);
    assert_eq!(post(&owner, &format!("allow={renewed}&run={id}")).0, 200);
    assert_ne!(post(&owner, &format!("revoke={current}&run={id}")).0, 200);
    assert_eq!(request(&other, &observe).2, frame);
    let action = Request {
        method: "POST".into(),
        session: owner.clone(),
        path: format!("/api/9?input={id}&seq=1"),
        input: Some("1,500,320".into()),
        ..Default::default()
    };
    assert_ne!(post(&other, &format!("input={id}&seq=1")).0, 202);
    let response = svc.handle(&action).unwrap().reply;
    assert_eq!(response.0, 202);
    let (_, next) = job(&serde_json::from_slice(&response.2).unwrap());
    assert_eq!(&next[1000000..1000004], &[255, 0, 0, 255]);
    private::write_json(&tmp.path().join("reviews.json"), &json!([])).unwrap();
    assert_eq!(request(&other, &observe).0, 404);
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let mut q = svc.queue.lock().unwrap();
        q.maintain();
        let list = q.list(
            &svc.logins.lock().unwrap().get(&owner).unwrap(),
            &owner,
            true,
            &svc.policy,
        );
        if serde_json::from_slice::<Value>(&list.2).unwrap()["pulls"][0]["busy"] != true {
            break;
        }
        drop(q);
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(50));
    }
}
