use parcela::{
    environment::control::{self, Action, Server},
    environment::lifecycle,
    process,
    project::config::Manifest,
    state::private,
    state::registry::{Registry, Role, SessionStatus},
};
use std::{
    fs,
    os::unix::{fs::symlink, net::UnixListener},
    process::Command,
    thread,
    time::Duration,
};
use tempfile::TempDir;
use uuid::Uuid;

/// A record's children: one `web` process with this identity.
fn web(
    identity: &process::Identity,
) -> std::collections::BTreeMap<String, parcela::environment::supervisor::Child> {
    std::collections::BTreeMap::from([(
        "web".to_owned(),
        parcela::environment::supervisor::Child {
            identity: Some(identity.clone()),
            listener: None,
            exit: None,
            restarts: 0,
            stopped: false,
            native: Default::default(),
        },
    )])
}

fn control_socket(runtime: &std::path::Path) -> std::path::PathBuf {
    parcela::state::sockets::environment(runtime)
        .unwrap()
        .control
}

fn fixture() -> (
    TempDir,
    Registry,
    parcela::state::registry::Workspace,
    parcela::state::registry::Session,
) {
    let temp = TempDir::new_in("/tmp").unwrap();
    let source = temp.path().join("source");
    fs::create_dir(&source).unwrap();
    let manifest: Manifest = Manifest::parse(
        "version: 1\nproject: app\nservices: {web: {command: bin/web, http: {healthcheck: /}}}\n",
    )
    .unwrap();
    let mut registry = Registry::open(&temp.path().join("state"), true)
        .unwrap()
        .unwrap();
    let workspace = registry
        .adopt(&manifest, &source, Role::Preview, "auth")
        .unwrap();
    let session = registry
        .begin_session(
            &workspace,
            &Uuid::new_v4().to_string(),
            32001,
            "up",
            "https://auth-app.localhost",
        )
        .unwrap();
    (temp, registry, workspace, session)
}

#[test]
fn unavailable_owner_is_unknown_and_inspection_creates_no_runtime() {
    let (_temp, registry, workspace, _session) = fixture();
    let status = lifecycle::status(&registry, &workspace).unwrap();
    assert_eq!(status["state"], "unknown");
    assert!(status.get("recovery").is_none());
    assert_eq!(status["live_health_verified"], false);
    assert!(lifecycle::down(&registry, &workspace).is_err());
    assert!(!registry.runtime_path(&workspace).exists());
}

#[test]
fn down_converges_a_start_that_died_before_saving_its_record() {
    let (_temp, registry, workspace, _session) = fixture();
    let path = registry.runtime_path(&workspace);
    private::directory(&path).unwrap();
    let held = private::Lock::acquire(&path.join("owner.lock")).unwrap();
    assert!(lifecycle::down(&registry, &workspace).is_err());
    drop(held);
    // A child forked by a parallel test can share the lock's file for a moment.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let stopped = loop {
        match lifecycle::down(&registry, &workspace) {
            Ok(stopped) => break stopped,
            Err(error) => assert!(std::time::Instant::now() < deadline, "{error:#}"),
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(stopped["state"], "stopped");
    let current = registry.session(&workspace.id).unwrap().unwrap();
    assert_eq!(current.status, SessionStatus::Stopped);
}

#[test]
fn repeated_down_is_noop_without_runtime_or_process_signaling() {
    let (_temp, mut registry, workspace, session) = fixture();
    registry
        .session_status(&session, SessionStatus::Stopped)
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            lifecycle::down(&registry, &workspace).unwrap()["already_stopped"],
            true
        );
    }
    assert!(!registry.runtime_path(&workspace).exists());
}

#[test]
fn stale_nonce_or_generation_never_reaches_owner_actions() {
    let (_temp, registry, workspace, session) = fixture();
    let path = registry.runtime_path(&workspace);
    let server = Server::bind(&path).unwrap();
    for nonce in [true, false] {
        let mut stale = session.clone();
        if nonce {
            stale.token = Uuid::new_v4().to_string();
        } else {
            stale.generation += 1;
        }
        use std::io::{Read, Write};
        let mut stream = std::os::unix::net::UnixStream::connect(control_socket(&path)).unwrap();
        let request = serde_json::json!({"environment_id": stale.environment_id, "token": stale.token, "generation": stale.generation, "action": {"type": "stop"}});
        writeln!(stream, "{request}").unwrap();
        assert!(server.receive(&session).unwrap().is_none());
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.contains("stale or foreign owner request"));
    }
    let root = path.clone();
    let selected = session.clone();
    let client = thread::spawn(move || control::request(&root, &selected, Action::Status));
    let pending = loop {
        if let Some(pending) = server.receive(&session).unwrap() {
            break pending;
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert!(matches!(pending.action, Action::Status));
    pending
        .reply(&session, Ok(serde_json::json!({"verified": true})))
        .unwrap();
    assert_eq!(client.join().unwrap().unwrap()["verified"], true);
    drop(server);
    assert!(!control_socket(&path).exists());
}

#[test]
fn disconnected_caller_retains_complete_stop_and_cannot_fail_owner() {
    use std::{io::Write, os::unix::net::UnixStream};

    let (_temp, registry, workspace, session) = fixture();
    let path = registry.runtime_path(&workspace);
    let server = Server::bind(&path).unwrap();
    let request = serde_json::json!({"environment_id": session.environment_id, "token": session.token, "generation": session.generation, "action": {"type": "stop"}});
    let mut caller = UnixStream::connect(control_socket(&path)).unwrap();
    writeln!(caller, "{request}").unwrap();
    caller.shutdown(std::net::Shutdown::Both).unwrap();
    drop(caller);
    let pending = server.receive(&session).unwrap().unwrap();
    assert!(matches!(pending.action, Action::Stop));
    assert!(
        pending
            .reply(
                &session,
                Ok(serde_json::json!({"stop_accepted": true, "unread": "x".repeat(1_000_000)})),
            )
            .is_err()
    );
    assert!(server.receive(&session).unwrap().is_none());

    let mut caller = UnixStream::connect(control_socket(&path)).unwrap();
    caller.write_all(b"{\"action\":").unwrap();
    drop(caller);
    assert!(server.receive(&session).unwrap().is_none());
}

#[test]
fn control_server_never_replaces_or_removes_foreign_sockets_or_links() {
    let (_temp, registry, workspace, session) = fixture();
    let path = registry.runtime_path(&workspace);
    private::directory(&path).unwrap();
    parcela::state::sockets::prepare(&control_socket(&path)).unwrap();
    let foreign = UnixListener::bind(control_socket(&path)).unwrap();
    assert!(Server::bind(&path).is_err());
    assert!(control_socket(&path).exists());
    drop(foreign);
    fs::remove_file(control_socket(&path)).unwrap();
    let owner = Server::bind(&path).unwrap();
    fs::rename(control_socket(&path), path.join("original.sock")).unwrap();
    let replacement = UnixListener::bind(control_socket(&path)).unwrap();
    drop(owner);
    assert!(control_socket(&path).exists());
    drop(replacement);
    fs::remove_file(control_socket(&path)).unwrap();
    symlink(path.join("original.sock"), control_socket(&path)).unwrap();
    assert!(control::request(&path, &session, Action::Stop).is_err());
    assert!(control_socket(&path).is_symlink());
    fs::remove_file(control_socket(&path)).unwrap();
}

#[test]
fn backend_output_is_bounded_and_control_commands_have_deadlines() {
    let output = process::capture(
        Command::new("sh").args(["-c", "printf output; printf error >&2"]),
        Duration::from_secs(1),
        1024,
    )
    .unwrap();
    assert_eq!(output.stdout, b"output");
    assert_eq!(output.stderr, b"error");
    assert!(
        process::capture(
            Command::new("sh").args(["-c", "printf oversized"]),
            Duration::from_secs(1),
            2
        )
        .is_err()
    );
    assert!(
        process::capture(
            Command::new("sh").args(["-c", "sleep 10"]),
            Duration::from_millis(30),
            1024
        )
        .is_err()
    );
}

#[test]
fn malformed_owner_health_response_stays_unknown() {
    let (_temp, registry, workspace, session) = fixture();
    let server = Server::bind(&registry.runtime_path(&workspace)).unwrap();
    let owner = thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let pending = loop {
            if let Some(pending) = server.receive(&session).unwrap() {
                break pending;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "malformed-response fixture received no request"
            );
            thread::sleep(Duration::from_millis(10));
        };
        pending
            .reply(&session, Ok(serde_json::json!({"state": "ready"})))
            .unwrap();
    });
    let status = lifecycle::status(&registry, &workspace).unwrap();
    owner.join().unwrap();
    assert_eq!(status["state"], "unknown");
    assert_eq!(status["live_health_verified"], false);
}

#[test]
fn an_interrupted_stop_finishes_by_stopping_recorded_survivors() {
    use parcela::environment::record::{Phase, Record};

    let (_temp, mut registry, workspace, session) = fixture();
    let path = registry.runtime_path(&workspace);
    private::directory(&path).unwrap();
    let lock = private::Lock::acquire(&path.join("owner.lock")).unwrap();
    let control = Server::bind(&path).unwrap();
    let mut child = Command::new("sleep").arg("60").spawn().unwrap();
    let identity = process::Identity::read(child.id()).unwrap().unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    let mut record = Record {
        session: session.clone(),
        phase: Phase::Running,
        owner: identity.clone(),
        lock: lock.identity().unwrap(),
        control: private::Identity::read(&control_socket(&path)).unwrap(),
        children: web(&identity),
        processes: vec![identity],
        manifest: Manifest::parse(
            "version: 1\nproject: app\nservices: {web: {command: bin/web, http: {healthcheck: /}}}\n",
        )
        .unwrap(),
        diagnostic: None,
        expires_at_unix_ms: None,
        share: Default::default(),
    };
    record.save(&path).unwrap();
    drop(control);
    drop(lock);

    let mut survivor = process::OwnedChild::spawn(Command::new("sleep").arg("60")).unwrap();
    let survivor_identity = process::Identity::read(survivor.id()).unwrap().unwrap();
    record.processes.push(survivor_identity.clone());
    record.phase = Phase::Stopping;
    record.save(&path).unwrap();
    registry
        .session_status(&session, SessionStatus::Stopping)
        .unwrap();
    let status = lifecycle::status(&registry, &workspace).unwrap();
    assert_eq!(status["recovery"], "finish_stop");
    // The survivor is signaled through its recorded identity, never through a bare pid.
    assert_eq!(
        lifecycle::down(&registry, &workspace).unwrap()["state"],
        "stopped"
    );
    assert!(!survivor_identity.alive());
    survivor.stop(libc::SIGKILL).unwrap();
    assert_eq!(
        registry.session(&workspace.id).unwrap().unwrap().status,
        SessionStatus::Stopped
    );
    assert_eq!(Record::read(&path, &session).unwrap().phase, Phase::Stopped);
    assert!(!control_socket(&path).exists());
    assert_eq!(
        lifecycle::down(&registry, &workspace).unwrap()["already_stopped"],
        true
    );
}

#[test]
fn contending_stop_waits_for_same_generation_completion() {
    contending_stop(false);
}

#[test]
fn contending_stop_refuses_a_successor_generation() {
    contending_stop(true);
}

fn contending_stop(replace_session: bool) {
    use parcela::environment::record::{Phase, Record};

    let (_temp, mut registry, workspace, session) = fixture();
    let path = registry.runtime_path(&workspace);
    private::directory(&path).unwrap();
    let lock = private::Lock::acquire(&path.join("owner.lock")).unwrap();
    let control = Server::bind(&path).unwrap();
    let mut child = process::OwnedChild::spawn(Command::new("sleep").arg("60")).unwrap();
    let identity = process::Identity::read(child.id()).unwrap().unwrap();
    child.stop(libc::SIGTERM).unwrap();
    let mut record = Record {
        session: session.clone(),
        phase: Phase::Stopping,
        owner: identity.clone(),
        lock: lock.identity().unwrap(),
        control: private::Identity::read(&control_socket(&path)).unwrap(),
        children: web(&identity),
        processes: vec![identity],
        manifest: Manifest::parse(
            "version: 1\nproject: app\nservices: {web: {command: bin/web, http: {healthcheck: /}}}\n",
        )
        .unwrap(),
        diagnostic: None,
        expires_at_unix_ms: None,
        share: Default::default(),
    };
    record.save(&path).unwrap();
    drop(control);
    registry
        .session_status(&session, SessionStatus::Stopping)
        .unwrap();
    let state = registry.state_path().to_path_buf();
    let expected = session.clone();
    let target = workspace.clone();
    let owner = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        let mut writer = Registry::open(&state, true).unwrap().unwrap();
        record.phase = Phase::Stopped;
        record.save(&path).unwrap();
        writer
            .session_status(&expected, SessionStatus::Stopped)
            .unwrap();
        let successor = replace_session.then(|| {
            writer
                .begin_session(
                    &target,
                    expected.router_token.as_deref().unwrap(),
                    32002,
                    "up",
                    expected.public_url.as_deref().unwrap(),
                )
                .unwrap()
        });
        drop(lock);
        successor
    });
    let result = lifecycle::down(&registry, &workspace);
    let successor = owner.join().unwrap();
    let current = registry.session(&workspace.id).unwrap().unwrap();
    if let Some(successor) = successor {
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("generation changed")
        );
        assert_eq!(current.token, successor.token);
        assert_eq!(current.status, SessionStatus::Starting);
    } else {
        assert_eq!(result.unwrap()["state"], "stopped");
        assert_eq!(current.token, session.token);
    }
}

#[test]
fn waiting_stop_reaches_the_recovered_same_generation_controller() {
    waiting_stop(false);
}

#[test]
fn waiting_stop_never_reaches_a_replaced_control_socket() {
    waiting_stop(true);
}

fn waiting_stop(replace_control: bool) {
    use parcela::environment::record::{Phase, Record};
    use std::time::Instant;

    let (_temp, mut registry, workspace, session) = fixture();
    let path = registry.runtime_path(&workspace);
    private::directory(&path).unwrap();
    let lock = private::Lock::acquire(&path.join("owner.lock")).unwrap();
    let control = Server::bind(&path).unwrap();
    let mut child = process::OwnedChild::spawn(Command::new("sleep").arg("60")).unwrap();
    let identity = process::Identity::read(child.id()).unwrap().unwrap();
    child.stop(libc::SIGTERM).unwrap();
    let mut record = Record {
        session: session.clone(),
        phase: Phase::Starting,
        owner: process::Identity::read(std::process::id()).unwrap().unwrap(),
        lock: lock.identity().unwrap(),
        control: private::Identity::read(&control_socket(&path)).unwrap(),
        children: web(&identity),
        processes: vec![identity],
        manifest: Manifest::parse(
            "version: 1\nproject: app\nservices: {web: {command: bin/web, http: {healthcheck: /}}}\n",
        )
        .unwrap(),
        diagnostic: None,
        expires_at_unix_ms: None,
        share: Default::default(),
    };
    record.save(&path).unwrap();
    let (control, retained_control) = if replace_control {
        fs::rename(control_socket(&path), path.join("retained.sock")).unwrap();
        (Server::bind(&path).unwrap(), Some(control))
    } else {
        (control, None)
    };
    let retained_path = path.join("retained.sock");
    let state = registry.state_path().to_path_buf();
    let expected = session.clone();
    let owner = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(2);
        let admitted = loop {
            if let Some(pending) = control.receive(&expected).unwrap() {
                assert!(matches!(pending.action, Action::Stop));
                record.phase = Phase::Stopping;
                record.save(&path).unwrap();
                let mut writer = Registry::open(&state, true).unwrap().unwrap();
                writer
                    .session_status(&expected, SessionStatus::Stopping)
                    .unwrap();
                pending
                    .reply(&expected, Ok(serde_json::json!({"stop_accepted":true})))
                    .unwrap();
                record.phase = Phase::Stopped;
                record.save(&path).unwrap();
                writer
                    .session_status(&expected, SessionStatus::Stopped)
                    .unwrap();
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            thread::sleep(Duration::from_millis(5));
        };
        drop(control);
        drop(lock);
        admitted
    });
    let result = parcela::environment::recovery::recover(&mut registry, &workspace, &session, true);
    let admitted = owner.join().unwrap();
    if replace_control {
        assert!(!admitted, "stop reached a replaced control socket");
        assert!(result.is_err());
        assert_eq!(
            registry.session(&workspace.id).unwrap().unwrap().status,
            SessionStatus::Starting
        );
        assert!(retained_path.exists());
    } else {
        assert!(admitted, "stop never reached the recovered controller");
        assert_eq!(result.unwrap()["state"], "stopped");
    }
    drop(retained_control);
    assert_eq!(
        registry.session(&workspace.id).unwrap().unwrap().token,
        session.token
    );
}

#[test]
fn fragmented_owner_request_waits_for_the_complete_frame() {
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
    };

    let (_temp, registry, workspace, session) = fixture();
    let path = registry.runtime_path(&workspace);
    let server = Server::bind(&path).unwrap();
    let mut caller = UnixStream::connect(control_socket(&path)).unwrap();
    caller
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let mut frame = serde_json::to_vec(&serde_json::json!({"environment_id": session.environment_id, "token": session.token, "generation": session.generation, "action": {"type": "status"}})).unwrap();
    frame.push(b'\n');
    let split = frame.len() / 2;
    caller.write_all(&frame[..split]).unwrap();
    let writer = thread::spawn(move || -> anyhow::Result<serde_json::Value> {
        thread::sleep(Duration::from_millis(40));
        caller.write_all(&frame[split..])?;
        let mut response = String::new();
        caller.read_to_string(&mut response)?;
        Ok(serde_json::from_str(&response)?)
    });
    let received = server.receive(&session).unwrap();
    if let Some(pending) = received {
        assert!(matches!(pending.action, Action::Status));
        pending
            .reply(&session, Ok(serde_json::json!({"accepted": true})))
            .unwrap();
    } else {
        let _ = writer.join();
        panic!("complete owner request arriving within the read budget must be admitted");
    }
    let response = writer.join().unwrap().unwrap();
    assert_eq!(response["result"], serde_json::json!({"accepted": true}));
    assert_eq!(response["error"], serde_json::Value::Null);
}

#[test]
fn unfinished_open_owner_request_is_rejected_within_a_bounded_wait() {
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
    };

    let (_temp, registry, workspace, session) = fixture();
    let path = registry.runtime_path(&workspace);
    let server = Server::bind(&path).unwrap();
    let mut caller = UnixStream::connect(control_socket(&path)).unwrap();
    caller
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    caller.write_all(b"{\"action\":").unwrap();
    let started = std::time::Instant::now();
    assert!(server.receive(&session).unwrap().is_none());
    assert!(started.elapsed() < Duration::from_secs(1));
    let mut response = String::new();
    caller.read_to_string(&mut response).unwrap();
    let response: serde_json::Value = serde_json::from_str(&response).unwrap();
    assert!(response["error"].is_string());
    assert_eq!(response["result"], serde_json::Value::Null);
}

#[test]
fn interrupted_status_only_recommends_actions_supported_by_the_record() {
    use parcela::environment::record::{Phase, Record};

    let (_temp, registry, workspace, session) = fixture();
    let path = registry.runtime_path(&workspace);
    private::directory(&path).unwrap();
    let lock_path = path.join("owner.lock");
    let lock = private::Lock::acquire(&lock_path).unwrap();
    let control = Server::bind(&path).unwrap();
    let current = process::Identity::read(std::process::id())
        .unwrap()
        .unwrap();
    let mut old = serde_json::to_value(&current).unwrap();
    old["boot"] = serde_json::json!(Uuid::new_v4());
    let old: process::Identity = serde_json::from_value(old).unwrap();
    let mut record = Record {
        session,
        phase: Phase::Running,
        owner: old.clone(),
        lock: lock.identity().unwrap(),
        control: private::Identity::read(&control_socket(&path)).unwrap(),
        children: web(&old),
        processes: vec![old],
        manifest: Manifest::parse(
            "version: 1\nproject: app\nservices: {web: {command: bin/web, stop: 'touch unexpected', http: {healthcheck: /}}}\n",
        )
        .unwrap(),
        diagnostic: None,
        expires_at_unix_ms: None,
        share: Default::default(),
    };
    drop(control);
    let check = |record: &Record, expected: &str| {
        record.save(&path).unwrap();
        let status = lifecycle::status(&registry, &workspace).unwrap();
        assert_eq!(status["state"], "interrupted");
        assert_eq!(status["recovery"], expected);
        assert!(!workspace.source.join("unexpected").exists());
    };
    check(&record, "inspect");
    drop(lock);
    check(&record, "finish_stop");
    record.children.get_mut("web").unwrap().stopped = true;
    check(&record, "exited");
    record.diagnostic = Some("shutdown incomplete".into());
    check(&record, "finish_stop");
    record.diagnostic = None;
    record.children.get_mut("web").unwrap().identity = None;
    check(&record, "inspect");
    record.children = web(&current);
    check(&record, "adopt");
    record.expires_at_unix_ms = Some(1);
    check(&record, "finish_stop");
    record.expires_at_unix_ms = None;
    record.share.domains.push(parcela::share::Domain {
        binding_path: None,
        service: None,
        name: "example.test".into(),
        prefix: Some("obsolete".into()),
        port: 443,
        paired: false,
    });
    check(&record, "inspect");
    fs::remove_file(&lock_path).unwrap();
    record.share.domains.clear();
    check(&record, "inspect");
    assert!(!lock_path.exists());
}

#[test]
fn rebooted_runs_converge_after_device_renumbering_but_not_replaced_locks() {
    use parcela::environment::record::{Phase, Record};
    use serde_json::json;

    for case in [
        "down",
        "up",
        "same-boot",
        "replaced-lock",
        "live-process",
        "live-child",
        "replaced-socket",
    ] {
        let (_temp, mut registry, workspace, session) = fixture();
        registry
            .session_status(&session, SessionStatus::Ready)
            .unwrap();
        let session = registry.session(&workspace.id).unwrap().unwrap();
        let path = registry.runtime_path(&workspace);
        private::directory(&path).unwrap();
        let lock = private::Lock::acquire(&path.join("owner.lock")).unwrap();
        let control = Server::bind(&path).unwrap();
        let socket = control_socket(&path);
        let control_identity = private::Identity::read(&socket).unwrap();
        // Bound while the original still exists, so the filesystem cannot reuse its inode;
        // dropping the server removes the original.
        let replacement = (case == "replaced-socket").then(|| {
            let aside = socket.with_extension("replacement");
            (UnixListener::bind(&aside).unwrap(), aside)
        });
        drop(control);
        // Reboot removes the temporary control socket, but leaves the persistent lock file.
        if socket.exists() {
            fs::remove_file(&socket).unwrap();
        }
        if let Some((_, aside)) = &replacement {
            fs::rename(aside, &socket).unwrap();
        }
        let current = process::Identity::read(std::process::id())
            .unwrap()
            .unwrap();
        let mut old = serde_json::to_value(&current).unwrap();
        old["boot"] = json!(Uuid::new_v4());
        let old: process::Identity = serde_json::from_value(old).unwrap();
        let mut dead = Command::new("sleep").arg("60").spawn().unwrap();
        let dead_identity = process::Identity::read(dead.id()).unwrap().unwrap();
        dead.kill().unwrap();
        dead.wait().unwrap();
        let mut recorded_lock = serde_json::to_value(lock.identity().unwrap()).unwrap();
        recorded_lock["device"] = json!(recorded_lock["device"].as_u64().unwrap() + 1);
        if case == "replaced-lock" {
            recorded_lock["inode"] = json!(recorded_lock["inode"].as_u64().unwrap() + 1);
        }
        let record = Record {
            session: session.clone(),
            phase: Phase::Running,
            owner: if case == "same-boot" {
                dead_identity
            } else {
                old.clone()
            },
            lock: serde_json::from_value(recorded_lock).unwrap(),
            control: control_identity,
            children: web(if case == "live-child" { &current } else { &old }),
            processes: vec![if case == "live-process" { current.clone() } else { old }],
            manifest: Manifest::parse("version: 1\nproject: app\nservices: {web: {command: bin/web, http: {healthcheck: /}}}\n").unwrap(),
            diagnostic: None,
        expires_at_unix_ms: None,
            share: Default::default(),
        };
        record.save(&path).unwrap();
        drop(lock);
        let saved = fs::read(path.join("owner.json")).unwrap();
        let status = lifecycle::status(&registry, &workspace).unwrap();
        assert_eq!(status["state"], "interrupted", "{case}");
        assert_eq!(status["recorded_session"]["status"], "ready");
        let expected = if matches!(case, "down" | "up") {
            "exited"
        } else {
            "inspect"
        };
        assert_eq!(status["recovery"], expected, "{case}");
        if case == "replaced-lock" {
            assert!(
                status["diagnostic"]
                    .as_str()
                    .unwrap()
                    .contains("lock file changed")
            );
        }
        assert_eq!(fs::read(path.join("owner.json")).unwrap(), saved);
        assert_eq!(
            registry.session(&workspace.id).unwrap().unwrap().status,
            SessionStatus::Ready
        );
        let result = if case == "up" {
            let lock = private::Lock::acquire(&path.join("owner.lock")).unwrap();
            parcela::environment::recovery::converge_crashed_session(
                &mut registry,
                &workspace,
                &lock,
            )
            .map(|converged| {
                assert!(converged);
            })
        } else {
            lifecycle::down(&registry, &workspace).map(|_| ())
        };
        let succeeds = matches!(case, "down" | "up");
        assert_eq!(result.is_ok(), succeeds, "{case}: {result:?}");
        assert_eq!(
            registry.session(&workspace.id).unwrap().unwrap().status,
            if succeeds {
                SessionStatus::Stopped
            } else {
                SessionStatus::Ready
            }
        );
        assert!(current.alive(), "reused PIDs must never be signaled");
        if succeeds {
            assert_eq!(
                lifecycle::down(&registry, &workspace).unwrap()["already_stopped"],
                true
            );
        }
        if replacement.is_some() {
            assert!(socket.exists(), "replacement socket must be preserved");
        }
    }
}

#[test]
fn release_stale_is_a_generation_bound_registry_change_only() {
    use parcela::environment::record::{Phase, Record};
    use serde_json::json;
    for case in [
        "release",
        "wrong-generation",
        "unchanged-lock",
        "owner.lock",
        "task.lock",
        "restart.lock",
        "launch.lock",
        "missing-lock",
        "socket",
        "owner",
        "child",
        "descendant",
        "blank",
        "different-boot",
        "unknown-child",
        "missing-child",
        "stop",
        "named-port",
        "kind",
        "shared",
        "token",
        "stopping",
    ] {
        let (_temp, mut registry, workspace, session) = fixture();
        registry
            .session_status(&session, SessionStatus::Ready)
            .unwrap();
        let path = registry.runtime_path(&workspace);
        private::directory(&path).unwrap();
        let lock_path = path.join("owner.lock");
        let lock = private::Lock::acquire(&lock_path).unwrap();
        let control = Server::bind(&path).unwrap();
        let socket = control_socket(&path);
        let current = process::Identity::read(std::process::id())
            .unwrap()
            .unwrap();
        let from_boot = |boot: &str| {
            let mut id = serde_json::to_value(&current).unwrap();
            id["boot"] = json!(boot);
            serde_json::from_value::<process::Identity>(id).unwrap()
        };
        let old = from_boot(&Uuid::new_v4().to_string());
        let mut record = Record {
            session: session.clone(), phase: Phase::Running, owner: old.clone(),
            lock: lock.identity().unwrap(), control: private::Identity::read(&socket).unwrap(),
            children: web(&old), processes: vec![old],
            manifest: Manifest::parse("version: 1\nproject: app\nservices: {web: {command: bin/web, http: {healthcheck: /}}}\n").unwrap(),
            diagnostic: None, expires_at_unix_ms: None, share: Default::default(),
        };
        drop(control);
        if case != "unchanged-lock" {
            fs::rename(&lock_path, path.join("original.lock")).unwrap();
            if case != "missing-lock" {
                drop(private::Lock::acquire(&lock_path).unwrap());
            }
        }
        drop(lock);
        let _busy = case
            .ends_with(".lock")
            .then(|| private::Lock::acquire(&path.join(case)).unwrap());
        let _listener = (case == "socket").then(|| UnixListener::bind(&socket).unwrap());
        match case {
            "owner" => record.owner = current.clone(),
            "child" => record.children = web(&current),
            "descendant" => record.processes.push(current.clone()),
            "blank" => record.processes.push(from_boot("")),
            "different-boot" => record.processes.push(from_boot(&Uuid::new_v4().to_string())),
            "unknown-child" => record.children.get_mut("web").unwrap().identity = None,
            "missing-child" => record.children.clear(),
            "stop" => record.manifest = Manifest::parse("version: 1\nproject: app\nservices: {web: {command: bin/web, stop: 'touch unexpected', http: {healthcheck: /}}}\n").unwrap(),
            "named-port" => {record.session.ports.insert("db".into(),32002);},
            "kind" => record.session.kind = "run".into(),
            "shared" => record.share.lan = Some(std::net::Ipv4Addr::LOCALHOST),
            "token" => record.session.token = Uuid::new_v4().to_string(),
            "stopping" => registry.session_status(&session, SessionStatus::Stopping).unwrap(),
            _ => {}
        }
        record.save(&path).unwrap();
        let saved = fs::read(path.join("owner.json")).unwrap();
        let before = registry.session(&workspace.id).unwrap().unwrap().status;
        let status = lifecycle::status(&registry, &workspace).unwrap();
        assert_eq!(
            status["diagnostic"]
                .as_str()
                .unwrap_or_default()
                .contains("--release-stale"),
            matches!(case, "release" | "wrong-generation"),
            "{case}: {}",
            status["diagnostic"]
        );
        assert_eq!(
            registry.session(&workspace.id).unwrap().unwrap().status,
            before
        );
        let generation = session.generation + i64::from(case == "wrong-generation");
        let run = || {
            Command::new(env!("CARGO_BIN_EXE_parcela"))
                .arg("--state-dir")
                .arg(registry.state_path())
                .args([
                    "--json",
                    "-w",
                    &workspace.id,
                    "down",
                    "--release-stale",
                    &generation.to_string(),
                ])
                .env("PARCELA_NO_TRUST", "1")
                .env("PARCELA_CONFIG", "/dev/null")
                .output()
                .unwrap()
        };
        let result = run();
        assert_eq!(
            result.status.success(),
            case == "release",
            "{case}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        if case == "release" {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()["released_stale"],
                true
            );
            assert!(!run().status.success(), "cannot replay a release");
        }
        assert_eq!(
            registry.session(&workspace.id).unwrap().unwrap().status,
            if case == "release" {
                SessionStatus::Stopped
            } else {
                before
            },
            "{case}"
        );
        assert_eq!(fs::read(path.join("owner.json")).unwrap(), saved);
        assert_eq!(socket.exists(), case == "socket");
        assert_eq!(lock_path.exists(), case != "missing-lock");
        assert!(!workspace.source.join("unexpected").exists());
        assert!(current.alive());
    }
}

#[test]
fn down_stops_what_survives_a_crashed_owner_by_recorded_identity() {
    use parcela::environment::record::{Phase, Record};

    let (_temp, mut registry, workspace, session) = fixture();
    registry
        .session_status(&session, SessionStatus::Ready)
        .unwrap();
    let path = registry.runtime_path(&workspace);
    private::directory(&path).unwrap();
    let lock = private::Lock::acquire(&path.join("owner.lock")).unwrap();
    let sockets = parcela::state::sockets::environment(&path).unwrap();
    parcela::state::sockets::prepare(&sockets.control).unwrap();
    let control = UnixListener::bind(&sockets.control).unwrap();

    let mut owner = Command::new("sleep").arg("60").spawn().unwrap();
    let owner_identity = process::Identity::read(owner.id()).unwrap().unwrap();
    let mut supervisor = Command::new("sh")
        .args(["-c", "sleep 60 & sleep 60 & wait"])
        .spawn()
        .unwrap();
    let supervisor_identity = process::Identity::read(supervisor.id()).unwrap().unwrap();
    let tree = loop {
        let tree = process::tree(std::slice::from_ref(&supervisor_identity)).unwrap();
        if tree.len() == 3 {
            break tree;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let mut record = Record {
        session: registry.session(&workspace.id).unwrap().unwrap(),
        phase: Phase::Running,
        owner: owner_identity.clone(),
        lock: lock.identity().unwrap(),
        control: private::Identity::read(&sockets.control).unwrap(),
        children: web(&supervisor_identity),
        processes: tree.clone(),
        manifest: Manifest::parse(
            "version: 1\nproject: app\nservices: {web: {command: bin/web, http: {healthcheck: /}}}\n",
        )
        .unwrap(),
        diagnostic: None,
        expires_at_unix_ms: None,
        share: Default::default(),
    };
    record.save(&path).unwrap();
    drop(control);
    drop(lock);
    owner.kill().unwrap();
    owner.wait().unwrap();

    let survivor = tree
        .iter()
        .find(|identity| identity.pid != supervisor_identity.pid)
        .unwrap()
        .clone();
    for identity in &tree {
        if identity != &survivor {
            unsafe { libc::kill(identity.pid as i32, libc::SIGKILL) };
        }
    }
    supervisor.wait().unwrap();
    assert!(!supervisor_identity.alive() && survivor.alive());
    let status = lifecycle::status(&registry, &workspace).unwrap();
    assert_eq!(status["state"], "interrupted");
    assert_eq!(status["recovery"], "finish_stop");
    assert!(survivor.alive());
    assert!(
        registry
            .begin_session(
                &workspace,
                &Uuid::new_v4().to_string(),
                32001,
                "up",
                "https://auth-app.localhost",
            )
            .is_err(),
        "a crashed environment blocks up until it converges"
    );
    // The survivor outlived its parent, so it is stopped by its recorded identity.
    let stopped = lifecycle::down(&registry, &workspace).unwrap();
    assert_eq!(stopped["state"], "stopped");
    assert!(!survivor.alive());
    assert_eq!(stopped["generation"], session.generation);
    assert_eq!(
        registry.session(&workspace.id).unwrap().unwrap().status,
        SessionStatus::Stopped
    );
    record = Record::read(&path, &record.session).unwrap();
    assert_eq!(record.phase, Phase::Stopped);
    assert!(!sockets.control.exists());
    assert_eq!(
        lifecycle::down(&registry, &workspace).unwrap()["already_stopped"],
        true
    );
    let next = registry
        .begin_session(
            &workspace,
            &Uuid::new_v4().to_string(),
            32001,
            "up",
            "https://auth-app.localhost",
        )
        .unwrap();
    assert_eq!(next.generation, session.generation + 1);
}

fn wait_for(state: &std::path::Path, id: &str, timeout: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_parcela"));
    cmd.arg("--state-dir")
        .arg(state)
        .args(["--json", "-w", id, "wait", "--timeout", timeout])
        .env("PARCELA_NO_TRUST", "1")
        .env("PARCELA_CONFIG", "/dev/null");
    cmd
}

#[test]
fn wait_does_not_trust_recorded_readiness_or_hang_on_a_silent_owner() {
    let (_temp, mut registry, workspace, session) = fixture();
    registry
        .session_status(&session, SessionStatus::Ready)
        .unwrap();
    let _silent = Server::bind(&registry.runtime_path(&workspace)).unwrap();
    let start = std::time::Instant::now();
    let result = wait_for(registry.state_path(), &workspace.id, "1")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(124), "{result:?}");
    assert!(start.elapsed() < Duration::from_secs(4));
    let row: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(row["ready"], false);
    assert_eq!(row["state"], "unknown");
    assert_eq!(row["timed_out"], true);
    assert!(row["diagnostic"].as_str().unwrap().contains("Timed out"));
    assert!(!row.to_string().contains(&session.token));
}

#[test]
fn wait_sticks_to_the_selected_run_across_restarts() {
    let (_temp, mut registry, workspace, session) = fixture();
    let server = Server::bind(&registry.runtime_path(&workspace)).unwrap();
    let cli = wait_for(registry.state_path(), &workspace.id, "4")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let pending = loop {
        if let Some(pending) = server.receive(&session).unwrap() {
            break pending;
        }
        assert!(std::time::Instant::now() < deadline, "no wait request");
        thread::sleep(Duration::from_millis(10));
    };
    registry
        .session_status(&session, SessionStatus::Stopped)
        .unwrap();
    drop(server);
    let next = registry
        .begin_session(
            &workspace,
            &Uuid::new_v4().to_string(),
            32001,
            "up",
            "https://auth-app.localhost",
        )
        .unwrap();
    pending
        .reply(&session, Err(anyhow::anyhow!("restarted")))
        .unwrap();
    let result = cli.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let row: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(row["state"], "replaced");
    assert_eq!(row["workspace"]["generation"], session.generation);
    assert!(!row.to_string().contains(&next.token));
}
