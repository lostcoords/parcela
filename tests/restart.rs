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
    command: exec python3 -m http.server $PORT --bind 127.0.0.1
    http: {healthcheck: /}
"#;
const API: &str = r#"  api:
    command: exec python3 -m http.server $PORT --bind 127.0.0.1
    http: {healthcheck: /, subdomain: api}
"#;

struct Fixture(TempDir);

impl Fixture {
    fn new(project: &str, config: &str) -> Self {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("parcela.yaml"), project).unwrap();
        let proxy = available().local_addr().unwrap().port();
        fs::write(
            dir.path().join("config.yaml"),
            format!("proxy:\n  port: {proxy}\n{config}"),
        )
        .unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str]) -> Output {
        let path = self.0.path();
        Command::new(env!("CARGO_BIN_EXE_parcela"))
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
            .args(args)
            .output()
            .unwrap()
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
    TcpListener::bind(("127.0.0.1", 0)).unwrap()
}

#[test]
fn restart_resolves_tools_once_before_stopping_the_current_run() {
    if parcela::process::on_path("caddy").is_none() {
        return;
    }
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
    let identity = |pid: &Value| {
        Identity::read(pid.as_u64().unwrap() as u32)
            .unwrap()
            .unwrap()
    };
    let owner = identity(&first["live"]["owner_pid"]);
    let worker = identity(&fixture.success(&["status", "--current"])["processes"][0]["pid"]);
    fs::remove_file(&manager).unwrap();
    signal_verified(&owner, libc::SIGKILL, false).unwrap();
    let until = Instant::now() + Duration::from_secs(4);
    while owner.alive() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(20));
    }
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

#[test]
fn restart_reuses_only_its_own_ports_in_a_full_range() {
    if parcela::process::on_path("caddy").is_none() {
        return;
    }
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
    let fixture = Fixture::new(WEB, &format!("ports:\n  backend: {low}-{high}\n"));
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
