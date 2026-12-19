#[cfg(target_os = "linux")]
#[path = "fixtures/copied.rs"]
mod copied;
mod fixtures;

use parcela::process::{Identity, signal_verified};
use serde_json::Value;
use std::{
    fs,
    net::TcpListener,
    process::{Command, Output},
    time::{Duration, Instant},
};
use tempfile::TempDir;

const WEB: &str = r#"version: 1
project: restart
hooks:
  setup: {command: 'echo done >> setups'}
services:
  web:
    command: exec python3 loopback.py
    http: {healthcheck: /}
"#;
const API: &str = r#"  api:
    command: exec python3 loopback.py
    http: {healthcheck: /, subdomain: api}
"#;

struct Fixture(TempDir);

impl Fixture {
    fn new(project: &str, config: &str) -> Self {
        // These fixtures use independent state directories, so one fixture's
        // port lease is invisible to the others between probing and startup.
        // Keep automatic backend ranges disjoint across concurrent tests.
        use std::sync::atomic::{AtomicU16, Ordering};
        static NEXT: AtomicU16 = AtomicU16::new(30600);
        let low = NEXT.fetch_add(16, Ordering::Relaxed);
        assert!(low < 32000, "test backend range exhausted");
        Self::with_ports(project, config, low, low + 15)
    }

    fn with_ports(project: &str, config: &str, low: u16, high: u16) -> Self {
        let dir = TempDir::new().unwrap();
        fixtures::write_loopback(dir.path());
        fs::write(dir.path().join("parcela.yaml"), project).unwrap();
        let proxy = available().local_addr().unwrap().port();
        fs::write(
            dir.path().join("config.yaml"),
            format!("proxy:\n  port: {proxy}\nports:\n  backend: {low}-{high}\n{config}"),
        )
        .unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(std::path::Path::new(env!("CARGO_BIN_EXE_parcela")), args)
            .output()
            .unwrap()
    }

    fn command(&self, executable: &std::path::Path, args: &[&str]) -> Command {
        let path = self.0.path();
        let mut command = Command::new(executable);
        command
            .args(["--json", "--path"])
            .arg(path)
            .arg("--state-dir")
            .arg(path.join("state"))
            .env("PARCELA_CONFIG", path.join("config.yaml"))
            .env("PARCELA_NO_TRUST", "1")
            .env("DO_NOT_TRACK", "1")
            .env_remove("PARCELA_HTTPS_PORT")
            .env_remove("PARCELA_LAN")
            .env_remove("PARCELA_TAILSCALE")
            .env_remove("PARCELA_DOMAIN")
            .env_remove("PARCELA_DOMAIN_PORT")
            .args(args);
        command
    }

    fn success(&self, args: &[&str]) -> Value {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.run(&["down"]);
        let _ = self.run(&["proxy", "stop"]);
    }
}

fn available() -> TcpListener {
    // Kernel-assigned ports can recur between releasing a probe and
    // starting its proxy. Use a separate range from the fixture backends
    // and leave the adjacent port for the two-slot test.
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(32000);
    loop {
        let port = NEXT.fetch_add(2, Ordering::Relaxed);
        assert!(port < 32600, "test port range exhausted");
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(socket) => return socket,
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(e) => panic!("cannot reserve fixture port: {e}"),
        }
    }
}

#[test]
fn restart_resolves_tools_once_before_stopping_the_current_run() {
    fixtures::require_caddy(&["python3"]);
    let port = available().local_addr().unwrap().port().to_string();
    let fixture = Fixture::new(WEB, "env:\n  command: sh manager\n");
    let dir = fixture.0.path();
    let manager = dir.join("manager");
    fs::write(&manager, "echo ok >> calls; echo '{}'").unwrap();
    fixture.success(&["up", "--detach", "--backend-port", &port]);
    let status = || fixture.success(&["status", "--current"]);
    let before = status();
    fs::write(&manager, "exit 7").unwrap();
    let failed = fixture.run(&["restart", "--detach", "--setup"]);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("env.command"));
    let after = status();
    assert_eq!(after["state"], "ready");
    assert_eq!(after["live"]["route_published"], true);
    assert_eq!(before["processes"], after["processes"]);
    assert_eq!(
        before["recorded_session"]["token"],
        after["recorded_session"]["token"]
    );
    fs::write(&manager, "echo ok >> calls; echo '{}'").unwrap();
    let next = fixture.success(&["restart", "--detach", "--backend-port", &port]);
    assert_eq!(fs::read_to_string(dir.join("calls")).unwrap(), "ok\nok\n");
    assert_eq!(fs::read_to_string(dir.join("setups")).unwrap(), "done\n");
    let runtime = dir
        .join("state/environments")
        .join(next["session"]["environment_id"].as_str().unwrap());
    assert!(!runtime.join("launch.json").exists());
}

#[test]
fn recovery_uses_the_original_tool_environment_when_the_manager_disappears() {
    let fixture = Fixture::new(
        r#"version: 1
project: recovery
services:
  job:
    command: exec sleep 90
    stop: echo "$TOOL" > stopped
"#,
        "env:\n  command: sh manager\n",
    );
    let dir = fixture.0.path();
    let manager = dir.join("manager");
    fs::write(&manager, "echo '{\"TOOL\":\"from-start\"}'").unwrap();
    let first = fixture.success(&["up", "--detach"]);
    let owner = identity(&first["live"]["owner_pid"]);
    let worker = identity(&fixture.success(&["status", "--current"])["processes"][0]["pid"]);
    fs::remove_file(&manager).unwrap();
    interrupt(&owner);
    let down = fixture.run(&["down"]);
    if !down.status.success() {
        let _ = signal_verified(&worker, libc::SIGKILL, false);
        panic!("{}", String::from_utf8_lossy(&down.stderr));
    }
    assert!(!worker.alive());
    assert_eq!(
        fs::read_to_string(dir.join("stopped")).unwrap(),
        "from-start\n"
    );
}

fn identity(pid: &Value) -> Identity {
    Identity::read(pid.as_u64().unwrap() as u32)
        .unwrap()
        .unwrap()
}

fn interrupt(process: &Identity) {
    signal_verified(process, libc::SIGKILL, false).unwrap();
    let until = Instant::now() + Duration::from_secs(4);
    while process.alive() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn orphan_domain(paired: bool) -> (Fixture, Identity) {
    let listener = available();
    let fixture = Fixture::new(WEB, &format!("sharing:\n  pair_domains: {paired}\n"));
    let port = listener.local_addr().unwrap().port().to_string();
    drop(listener);
    let started = fixture.success(&[
        "up",
        "--detach",
        "--domain",
        "dev.test",
        "--domain-port",
        &port,
    ]);
    let status = fixture.success(&["status", "--current"]);
    let owner = identity(&started["live"]["owner_pid"]);
    let web = identity(&process(&status, "web")["pid"]);
    interrupt(&owner);
    (fixture, web)
}

#[test]
fn domain_autostart_restores_only_the_original_share_after_a_crash() {
    fixtures::require_caddy(&["python3"]);
    let (fixture, web) = orphan_domain(true);
    interrupt(&web);
    fixture.success(&["config", "unset", "sharing.pair_domains"]);
    let skipped = fixture.run(&["autostart", "run"]);
    assert!(!skipped.status.success());
    assert!(String::from_utf8_lossy(&skipped.stderr).contains("domain naming or pairing changed"));
    fixture.success(&["config", "set", "sharing.pair_domains", "true"]);
    fixture.success(&["config", "add", "sharing.domains", "new.test"]);
    let result = fixture.success(&["autostart", "run"]);
    assert_eq!(result["environments"][0]["started"], true);
    let status = fixture.success(&["status", "--current"]);
    let web = &status["live"]["endpoints"]["web"];
    let url = "https://restart.dev.test";
    assert_eq!(web["shared"], serde_json::json!([url]));
    assert_eq!(web["shared_kinds"][url], "paired_domain");
}

#[test]
fn domain_recovery_refuses_policy_drift_but_can_still_stop() {
    fixtures::require_caddy(&["python3"]);
    let (fixture, _) = orphan_domain(false);
    fixture.success(&["config", "set", "sharing.pair_domains", "true"]);
    for args in [["up", "--detach"], ["autostart", "run"]] {
        let attempt = fixture.run(&args);
        let error = String::from_utf8_lossy(&attempt.stderr);
        assert!(!attempt.status.success(), "{args:?}");
        assert!(
            error.contains("domain naming or pairing changed"),
            "{error}"
        );
    }
    let recover = fixture.run(&["recover", "--detach"]);
    assert!(!recover.status.success());
    fixture.success(&["down"]);
}

#[test]
fn restart_reuses_only_its_own_ports_in_a_full_range() {
    fixtures::require_caddy(&["python3"]);
    let (first, second) = loop {
        let a = available();
        let port = a.local_addr().unwrap().port();
        if port < u16::MAX
            && let Ok(b) = TcpListener::bind(("127.0.0.1", port + 1))
        {
            break (a, b);
        }
    };
    let low = first.local_addr().unwrap().port();
    let high = second.local_addr().unwrap().port();
    let fixture = Fixture::with_ports(WEB, "", low, high);
    drop(first);
    fixture.success(&["up", "--detach"]);
    // One slot for the app, the other held by this unrelated process.
    let current = fixture.success(&["restart", "--detach"]);
    assert_eq!(current["session"]["backend_port"], low);
    let failed = fixture.run(&["restart", "--detach", "--backend-port", &high.to_string()]);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("already in use"));
    fs::write(fixture.0.path().join("parcela.yaml"), format!("{WEB}{API}")).unwrap();
    let failed = fixture.run(&["restart", "--detach"]);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("no free backend port"));
    let status = fixture.success(&["status", "--current"]);
    assert_eq!(
        status["recorded_session"]["token"],
        current["session"]["token"]
    );
    assert_eq!(status["live"]["route_published"], true);
    drop(second);
    for args in [
        vec!["restart", "--detach", "--backend-port", &low.to_string()],
        vec!["restart", "--detach"],
    ] {
        let next = fixture.success(&args);
        assert_eq!(next["session"]["endpoints"].as_array().unwrap().len(), 2);
        assert_eq!(next["live"]["route_published"], true);
    }
}

fn process<'a>(status: &'a Value, name: &str) -> &'a Value {
    status["processes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .unwrap()
}

#[test]
fn restart_service_keeps_sibling_pid_ports_setup_and_generation() {
    fixtures::require_caddy(&["python3"]);
    let fixture = Fixture::new(&format!("{WEB}{API}"), "");
    fixture.success(&["up", "--detach", "--no-share"]);
    let before = fixture.success(&["status", "--current"]);
    let old = process(&before, "web");
    assert_eq!(old["restartable"], true);
    assert_eq!(process(&before, "setup")["restartable"], false);
    let file = fixture.0.path().join("parcela.yaml");
    fs::write(&file, "invalid manifest").unwrap();
    // Use the original graph even if someone has started editing the manifest.
    let id = before["workspace"]["id"].as_str().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .args(["--json", "--workspace", id, "--state-dir"])
        .arg(fixture.0.path().join("state"))
        .env("PARCELA_CONFIG", fixture.0.path().join("config.yaml"))
        .env("DO_NOT_TRACK", "1")
        .env("PARCELA_DOMAIN", "ignored.example.test")
        .args(["restart", "web"])
        .output()
        .unwrap();
    fs::write(file, format!("{WEB}{API}")).unwrap();
    assert!(
        output.status.success(),
        "{output:?} {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["restarted"], true);
    assert_eq!(
        result["generation"],
        before["recorded_session"]["generation"]
    );
    assert_ne!(result["pid"], old["pid"]);
    let after = fixture.success(&["status", "--current"]);
    assert_eq!(after["state"], "ready");
    assert_eq!(after["live"]["route_published"], true);
    assert_eq!(process(&after, "web")["pid"], result["pid"]);
    assert_eq!(process(&before, "api"), process(&after, "api"));
    assert_eq!(before["recorded_session"], after["recorded_session"]);
    assert_eq!(before["live"]["owner_pid"], after["live"]["owner_pid"]);
    assert_eq!(after["live"]["endpoints"]["web"]["shared"], Value::Null);
    assert_eq!(
        fs::read_to_string(fixture.0.path().join("setups")).unwrap(),
        "done\n"
    );
}

#[test]
fn restart_worker_checks_dependencies_and_replaces_failed_service() {
    let fixture = Fixture::new(
        r#"version: 1
project: restart
services:
  db: {command: 'exec sleep 300'}
  worker:
    command: 'if test -f fail; then exit 9; fi; exec sleep 300'
    depends_on: [db]
    healthcheck: 'test ! -f unavailable'
  managed: {command: 'exec sleep 300', stop: 'echo stopped >> stops'}
"#,
        "",
    );
    fixture.success(&["up", "--detach", "--no-share"]);
    let before = fixture.success(&["status", "--current"]);
    for name in ["managed", "db", "bad"] {
        let result = fixture.run(&["restart", name]);
        assert!(!result.status.success());
        let row: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(row["restarted"], false);
        assert!(row["diagnostic"].is_string());
        if name != "bad" {
            assert_eq!(process(&before, name)["restartable"], false)
        }
    }
    for flag in ["--detach", "--setup", "--no-share", "--lan"] {
        assert!(!fixture.run(&["restart", "worker", flag]).status.success());
    }
    let status = || fixture.success(&["status", "--current"]);
    assert_eq!(before["processes"], status()["processes"]);
    let fail = fixture.0.path().join("fail");
    fs::write(&fail, "").unwrap();
    let result = fixture.run(&["restart", "worker"]);
    assert!(!result.status.success());
    let row: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(row["diagnostic"].as_str().unwrap().contains("exited"));
    assert_eq!(process(&status(), "worker")["state"], "exited");
    assert_eq!(status()["state"], "unhealthy");
    fs::remove_file(fail).unwrap();
    let ready = fixture.success(&["restart", "worker"]);
    let after = status();
    assert_eq!(ready["pid"], process(&after, "worker")["pid"]);
    assert_eq!(process(&before, "db"), process(&after, "db"));
    assert!(!fixture.0.path().join("stops").exists());
}

#[test]
fn down_cancels_restart_during_worker_readiness() {
    let fixture = Fixture::new(
        r#"version: 1
project: restart
services:
  worker:
    command: 'echo running >> starts; exec sleep 300'
    healthcheck: 'test ! -f unavailable'
"#,
        "",
    );
    fixture.success(&["up", "--detach", "--no-share"]);
    fs::write(fixture.0.path().join("unavailable"), "").unwrap();
    std::thread::scope(|scope| {
        let child = scope.spawn(|| fixture.run(&["restart", "worker"]));
        let deadline = Instant::now() + Duration::from_secs(10);
        while fs::read_to_string(fixture.0.path().join("starts"))
            .unwrap()
            .lines()
            .count()
            < 2
        {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(
            fixture.success(&["status", "--current"])["state"],
            "starting"
        );
        assert!(!fixture.run(&["restart", "worker"]).status.success());
        fixture.success(&["down"]);
        let result = child.join().unwrap();
        assert!(!result.status.success());
        let row: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert!(
            row["diagnostic"]
                .as_str()
                .unwrap()
                .contains("stopped during")
        );
    });
    assert_eq!(
        fixture.success(&["status", "--current"])["state"],
        "stopped"
    );
}

#[test]
fn failed_http_replacement_withdraws_routes_but_keeps_siblings_for_retry() {
    fixtures::require_caddy(&["python3"]);
    let manifest = WEB.replace(
        "exec python3",
        "if test -f fail; then exit 5; fi; exec python3",
    );
    let fixture = Fixture::new(&format!("{manifest}{API}"), "");
    fixture.success(&["up", "--detach", "--no-share"]);
    let status = || fixture.success(&["status", "--current"]);
    let before = status();
    let fail = fixture.0.path().join("fail");
    fs::write(&fail, "").unwrap();
    let result = fixture.run(&["restart", "web"]);
    assert!(!result.status.success());
    let row: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(row["diagnostic"].as_str().unwrap().contains("exited"));
    let error = status();
    assert_eq!(error["live"]["route_published"], false);
    assert_eq!(
        process(&before, "api")["pid"],
        process(&error, "api")["pid"]
    );
    fs::remove_file(fail).unwrap();
    fixture.success(&["restart", "web"]);
    let after = status();
    assert_eq!(after["state"], "ready");
    assert_eq!(after["live"]["route_published"], true);
    assert_eq!(
        process(&before, "api")["pid"],
        process(&after, "api")["pid"]
    );
}

#[test]
fn timed_preview_loses_its_domain_even_while_the_owner_is_frozen() {
    fixtures::require_caddy(&["python3"]);
    struct Resume(Identity);
    impl Drop for Resume {
        fn drop(&mut self) {
            let _ = signal_verified(&self.0, libc::SIGCONT, false);
        }
    }
    let fixture = Fixture::new(WEB, "");
    let port = available().local_addr().unwrap().port();
    let run = fixture.success(&[
        "up",
        "--name",
        "review",
        "--ttl",
        "5s",
        "--detach",
        "--domain",
        "dev.test",
        "--domain-port",
        &port.to_string(),
    ]);
    let owner = Identity::read(run["live"]["owner_pid"].as_u64().unwrap() as u32)
        .unwrap()
        .unwrap();
    assert_eq!(
        run["live"]["endpoints"]["web"]["shared"][0],
        "https://review-restart.dev.test"
    );
    let connected = || std::net::TcpStream::connect(("127.0.0.1", port)).is_ok();
    assert!(connected());
    let resume = Resume(owner);
    assert!(signal_verified(&resume.0, libc::SIGSTOP, false).unwrap());
    let until = Instant::now() + Duration::from_secs(12);
    while connected() {
        assert!(Instant::now() < until, "proxy kept serving expired preview");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(resume.0.alive());
    drop(resume);
    while fixture.success(&["status", "--current"])["state"] != "stopped" {
        assert!(Instant::now() < until, "owner did not wind down");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn plain_restart_never_adds_or_downgrades_a_share() {
    fixtures::require_caddy(&["python3"]);
    let port = available().local_addr().unwrap().port().to_string();
    let fixture = Fixture::new(
        WEB,
        &format!("sharing:\n  domains: [dev.test]\n  domain_port: {port}\n"),
    );
    fixture.success(&["up", "--detach", "--no-share"]);
    let status = fixture.success(&["restart", "--detach"]);
    assert!(
        status["live"]["endpoints"]["web"]["shared"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
    let url = "https://restart.private.test";
    fixture.success(&["restart", "--detach", "--domain", "private.test"]);
    fixture.success(&["config", "set", "sharing.pair_domains", "true"]);
    let gated = fixture.success(&["restart", "--detach"]);
    let web = &gated["live"]["endpoints"]["web"];
    assert_eq!(web["shared"], serde_json::json!([url]));
    assert_eq!(web["shared_kinds"][url], "paired_domain");
    fixture.success(&["config", "unset", "sharing.pair_domains"]);
    assert!(!fixture.run(&["restart", "--detach"]).status.success());
    let current = fixture.success(&["status", "--current"]);
    assert_eq!(current["live"]["owner_pid"], gated["live"]["owner_pid"]);
    fixture.success(&["restart", "--detach", "--no-share"]);
}

#[test]
fn a_port_alone_cannot_add_or_replace_a_domain_on_restart() {
    fixtures::require_caddy(&["python3"]);
    let fixture = Fixture::new(WEB, "sharing:\n  domains: [saved.test]\n");
    let private = fixture.success(&["up", "--detach", "--no-share"]);
    let port = available().local_addr().unwrap().port().to_string();
    let denied = fixture.run(&["restart", "--detach", "--domain-port", &port]);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("--domain-port cannot add"));
    let status = fixture.success(&["status", "--current"]);
    assert_eq!(status["live"]["owner_pid"], private["live"]["owner_pid"]);
    let mut args = [
        "restart",
        "--detach",
        "--domain",
        "review.test",
        "--domain-port",
        &port,
    ];
    fixture.success(&args);
    args[0] = "up";
    let next = available().local_addr().unwrap().port().to_string();
    fixture.success(&["restart", "--detach", "--domain-port", &next]);
    assert!(!fixture.run(&args).status.success());
    args[5] = &next;
    assert_eq!(fixture.success(&args)["already_running"], true);
}

#[test]
fn reuse_checks_all_domains_and_the_actual_port_before_adopting() {
    fixtures::require_caddy(&["python3"]);
    let fixture = Fixture::new(WEB, "");
    let port = available().local_addr().unwrap().port().to_string();
    let mut args = [
        "up",
        "--detach",
        "--domain",
        "one.dev.test",
        "--domain",
        "two.dev.test",
        "--domain-port",
        &port,
    ];
    let ready = fixture.success(&args);
    let owner = identity(&ready["live"]["owner_pid"]);
    args.swap(3, 5);
    assert_eq!(fixture.success(&args)["already_running"], true);
    let other_port = available().local_addr().unwrap().port().to_string();
    for orphan in [false, true] {
        if orphan {
            interrupt(&owner);
        }
        args[7] = &other_port;
        assert!(!fixture.run(&args).status.success());
        assert!(
            !fixture
                .run(&[
                    "up",
                    "--detach",
                    "--domain",
                    "one.dev.test",
                    "--domain-port",
                    &port
                ])
                .status
                .success()
        );
        assert!(
            !fixture
                .run(&["up", "--detach", "--no-share"])
                .status
                .success()
        );
        args[7] = &port;
    }
    fixture.success(&args);
}

#[test]
fn preview_role_persists_across_detach_restart_and_login() {
    fixtures::require_caddy(&["python3"]);
    let domain_port = available();
    let port = domain_port.local_addr().unwrap().port();
    let fixture = Fixture::new(
        WEB,
        &format!("sharing:\n  domains: [dev.test]\n  domain_port: {port}\n  pair_domains: true\n"),
    );
    drop(domain_port);
    let local = fixture.success(&["up", "--detach", "--name", "review"]);
    assert!(local["live"]["endpoints"]["web"]["shared"].is_null());
    let sharing = fixture.success(&["sharing"]);
    assert_eq!(sharing["role"], "preview");
    assert_eq!(sharing["domains"], serde_json::json!([]));
    let restarted = fixture.success(&["restart", "--detach"]);
    assert!(restarted["live"]["endpoints"]["web"]["shared"].is_null());

    fixture.success(&["restart", "--detach", "--domain", "dev.test"]);
    let next = available().local_addr().unwrap().port().to_string();
    let shared = fixture.success(&["restart", "--detach", "--domain-port", &next]);
    assert_eq!(
        shared["live"]["endpoints"]["web"]["shared_kinds"]["https://review-restart.dev.test"],
        "paired_domain"
    );
    let status = fixture.success(&["status", "--current"]);
    let web = identity(&process(&status, "web")["pid"]);
    interrupt(&identity(&shared["live"]["owner_pid"]));
    interrupt(&web);
    let login = fixture.run(&["autostart", "run"]);
    assert!(!login.status.success());
    assert!(String::from_utf8_lossy(&login.stderr).contains("sharing.previews is off"));
    fixture.success(&["config", "set", "sharing.previews", "true"]);
    let login = fixture.success(&["autostart", "run"]);
    assert_eq!(login["environments"][0]["started"], true);
    let status = fixture.success(&["status", "--current"]);
    assert_eq!(
        status["live"]["endpoints"]["web"]["shared"],
        serde_json::json!(["https://review-restart.dev.test"])
    );
}

#[test]
fn incompatible_proxy_refuses_a_serve_restart_before_shutdown() {
    fixtures::require_caddy(&["python3"]);
    let fixture = Fixture::new(WEB, "");
    let started = fixture.success(&["up", "--detach", "--no-share"]);
    let path = fixture.0.path().join("state/proxy/router.json");
    let mut router: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let original = router["protocol"].clone();
    router["protocol"] = (parcela::proxy::router::PROTOCOL + 1).into();
    parcela::state::private::write_json(&path, &router).unwrap();
    let attempt = fixture.run(&["restart", "--detach", "--tailscale"]);
    router["protocol"] = original;
    parcela::state::private::write_json(&path, &router).unwrap();
    assert!(!attempt.status.success());
    let error = String::from_utf8_lossy(&attempt.stderr);
    assert!(error.contains("Tailscale leases"), "{error}");
    let status = fixture.success(&["status", "--current"]);
    assert_eq!(status["live"]["owner_pid"], started["live"]["owner_pid"]);
}

#[cfg(target_os = "linux")]
#[test]
fn atomic_replacement_does_not_break_a_prepared_detached_launch() {
    fixtures::require_caddy(&["python3"]);
    let fixture = Fixture::new(WEB, "env:\n  command: sh replace\n");
    let dir = fixture.0.path();
    let bin = dir.join("parcela");
    fs::copy(env!("CARGO_BIN_EXE_parcela"), &bin).unwrap();
    // Simulate an atomic installation during preflight. This placeholder
    // cannot run the launch snapshot, but the running CLI still can.
    fs::write(
        dir.join("replace"),
        "set -e\ncp /bin/false next\nmv next parcela\necho '{}'\n",
    )
    .unwrap();
    let started = copied::output(&mut fixture.command(&bin, &["up", "--detach", "--no-share"]));
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    assert_eq!(fixture.success(&["status", "--current"])["state"], "ready");
    assert_eq!(fs::read(&bin).unwrap(), fs::read("/bin/false").unwrap());
}
