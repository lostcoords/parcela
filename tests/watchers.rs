mod fixtures;

use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;

struct Environment(TempDir);
impl Environment {
    fn new(config: &str) -> Self {
        let directory = TempDir::new().unwrap();
        fs::write(directory.path().join("parcela.yaml"), config).unwrap();
        Self(directory)
    }
    fn path(&self) -> &Path {
        self.0.path()
    }
    fn run(&self, args: &[&str]) -> Output {
        self.run_at(self.path(), args)
    }
    fn run_at(&self, path: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_parcela"))
            .args(["--json", "--path"])
            .arg(path)
            .arg("--state-dir")
            .arg(self.path().join("state"))
            .env("PARCELA_NO_TRUST", "1")
            .env("PORT", "12345")
            .env("PARCELA_URL", "https://foreign.localhost")
            .args(args)
            .output()
            .unwrap()
    }
    fn success(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}
impl Drop for Environment {
    fn drop(&mut self) {
        let _ = self.run(&["down"]);
        let _ = self.run_at(&self.path().join("web"), &["down"]);
        let _ = self.run(&["proxy", "stop"]);
    }
}

const WATCHER: &str = "version: 1\nproject: watcher\nreadiness_timeout_seconds: 3\nservices:\n  build:\n    command: 'echo watching; touch ready; exec sleep 300'\n    healthcheck: test -f ready\ntasks:\n  environment:\n    command: printf '%s' \"${PARCELA_URL-unset}:${PORT-unset}:${PARCELA_HOSTNAME-unset}\"\n";

#[test]
fn watcher_lifecycle_needs_no_proxy_ports_or_url() {
    let env = Environment::new(WATCHER);
    let doctor = env.success(&["doctor", "--caddy", "/nonexistent/caddy"]);
    assert_eq!(doctor["ready"], true);
    assert!(
        !env.path().join("state").exists(),
        "doctor must remain read-only"
    );
    let first = env.success(&["up", "--detach"]);
    assert_eq!(first["live"]["state"], "ready");
    assert_eq!(first["live"]["router_owned"], false);
    assert_eq!(first["live"]["route_published"], false);
    assert!(first["session"]["public_url"].is_null());
    assert!(first["session"]["backend_port"].is_null());
    assert!(first["session"]["router_token"].is_null());
    assert_eq!(first["session"]["endpoints"], serde_json::json!([]));
    assert_eq!(first["session"]["ports"], serde_json::json!({}));
    assert!(!env.path().join("state/proxy").exists());
    let status = env.success(&["status", "--current"]);
    assert_eq!(status["state"], "ready");
    assert!(status["url"].is_null());
    assert_eq!(status["processes"][0]["name"], "build");
    let context = env.success(&["context"]);
    assert_eq!(context["planned_urls"], serde_json::json!({}));
    let url = env.run(&["url"]);
    assert!(!url.status.success());
    assert!(String::from_utf8_lossy(&url.stderr).contains("no HTTP services or URL"));
    let task = env.run(&["task", "environment"]);
    assert!(
        task.status.success(),
        "{}",
        String::from_utf8_lossy(&task.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&task.stdout), "unset:unset:unset");
    let logs = env.run(&["logs", "build"]);
    assert!(logs.status.success());
    assert!(String::from_utf8_lossy(&logs.stdout).contains("watching"));
    let restarted = env.success(&["restart", "--detach"]);
    assert!(restarted["session"]["generation"].as_i64() > first["session"]["generation"].as_i64());
    assert_eq!(env.success(&["up", "--detach"])["already_running"], true);
    assert_eq!(env.success(&["down"])["state"], "stopped");
    assert_eq!(env.success(&["status", "--current"])["state"], "stopped");
    assert!(!env.path().join("state/proxy").exists());
}

#[test]
fn shell_tasks_reject_arguments_before_running_any_statement() {
    let env = Environment::new(&format!(
        "{WATCHER}  comment:
    command: 'touch side-effect # ignored'
  trailing:
    command: |
      false;
  compound:
    command: touch side-effect && true
  simple:
    command: touch side-effect
"
    ));
    env.success(&["register"]);
    for name in ["trailing", "comment", "compound", "simple"] {
        // After a trailing semicolon, appending "$@" used to run the supplied
        // arguments as a new command and hide the failure.
        let task = env.run(&["task", name, "--", "touch", "side-effect"]);
        assert!(!env.path().join("side-effect").exists(), "{name}");
        assert_eq!(task.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&task.stderr).contains("command: ["),
            "{task:?}"
        );
    }
    assert_eq!(env.run(&["task", "trailing"]).status.code(), Some(1));
}

#[test]
fn literal_task_arguments_and_explicit_shell_parameters_keep_their_boundaries() {
    let env = Environment::new(&format!(
        r#"{WATCHER}  print:
    command: [printf, '<%s>\n', '$HOME', '*', '']
  script:
    command:
      - /bin/sh
      - -c
      - |
        printf '%s\n' "$PARCELA_ENVIRONMENT_NAME" # project environment
        printf '<%s>\n' "$@";
        exit 23
      - script
"#
    ));
    env.success(&["register"]);
    let run = |name| {
        env.run(&[
            "task",
            name,
            "--",
            "two words",
            "",
            "'\"",
            "$HOME",
            "--flag",
            "$(touch side-effect)",
            "a\nb",
        ])
    };
    let expected = "<two words>\n<>\n<'\">\n<$HOME>\n<--flag>\n<$(touch side-effect)>\n<a\nb>\n";
    let task = run("print");
    assert!(task.status.success(), "{task:?}");
    assert_eq!(
        task.stdout,
        format!("<$HOME>\n<*>\n<>\n{expected}").as_bytes()
    );
    let task = run("script");
    assert_eq!(task.status.code(), Some(23), "{task:?}");
    assert_eq!(task.stdout, format!("primary\n{expected}").as_bytes());
    assert!(!env.path().join("side-effect").exists());
}

#[test]
fn literal_tasks_obey_the_same_timeout_as_scripts() {
    let env = Environment::new(&format!(
        "{WATCHER}  pause:\n    command: [sleep]\n    timeout_seconds: 1\n"
    ));
    env.success(&["register"]);
    let result = env.run(&["task", "pause", "--", "10"]);
    assert_eq!(result.status.code(), Some(124), "{result:?}");
}

#[test]
fn watcher_readiness_waits_for_hooks_and_command_healthchecks() {
    let env = Environment::new(
        "version: 1\nproject: checks\nreadiness_timeout_seconds: 1\nhooks:\n  prestart:\n    command: sleep 0.2; touch prepared\nservices:\n  build:\n    command: exec sleep 300\n    healthcheck: test -f missing\n",
    );
    let output = env.run(&["up", "--detach"]);
    assert!(!output.status.success());
    assert!(env.path().join("prepared").exists());
    assert!(String::from_utf8_lossy(&output.stderr).contains("healthcheck"));
    assert!(!env.path().join("state/proxy").exists());
}

#[test]
fn watcher_only_environments_reject_http_flags_and_literal_run() {
    for args in [
        vec!["up", "--detach", "--backend-port", "31010"],
        vec!["up", "--detach", "--lan"],
        vec!["up", "--detach", "--lan-ip", "192.0.2.1"],
        vec!["up", "--detach", "--tailscale"],
        vec!["up", "--detach", "--domain", "dev.example.com"],
        vec!["run", "--", "sleep", "1"],
    ] {
        let env = Environment::new(WATCHER);
        let output = env.run(&args);
        assert!(!output.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("HTTP service"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!env.path().join("state/proxy").exists());
    }
}

#[test]
fn watcher_named_ports_are_explicit_and_do_not_create_http_routes() {
    let env = Environment::new(&WATCHER.replace("services:", "ports: [reload]\nservices:"));
    let started = env.success(&["up", "--detach"]);
    assert!(started["session"]["ports"]["reload"].as_u64().unwrap() >= 20000);
    assert!(started["session"]["backend_port"].is_null());
    assert!(!env.path().join("state/proxy").exists());
}

#[test]
fn watcher_owner_recovery_adopts_the_same_process_without_a_proxy() {
    let env = Environment::new(WATCHER);
    let started = env.success(&["up", "--detach"]);
    let owner = started["live"]["owner_pid"].as_u64().unwrap() as u32;
    let process = env.success(&["status", "--current"])["processes"][0]["pid"]
        .as_u64()
        .unwrap();
    let identity = parcela::process::Identity::read(owner).unwrap().unwrap();
    parcela::process::signal_verified(&identity, libc::SIGKILL, false).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while identity.alive() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let status = env.success(&["status", "--current"]);
    assert_eq!(status["state"], "interrupted");
    assert_eq!(status["recovery"], "adopt");
    assert!(
        status["diagnostic"]
            .as_str()
            .unwrap()
            .contains("parcela up")
    );
    let recovered = env.success(&["up", "--detach"]);
    assert_eq!(recovered["session"]["token"], started["session"]["token"]);
    assert_eq!(
        env.success(&["status", "--current"])["processes"][0]["pid"],
        process
    );
    assert!(!env.path().join("state/proxy").exists());
}

#[test]
fn a_failed_worker_cannot_report_ready_on_the_tick_that_spawned_it() {
    let env =
        Environment::new("version: 1\nproject: exit\nservices:\n  worker: {command: 'exit 7'}\n");
    let output = env.run(&["up", "--detach"]);
    assert!(!output.status.success());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(message.contains("worker exited with code 7"), "{message}");
    assert!(!env.path().join("state/proxy").exists());
}

#[test]
fn foreground_watcher_exit_propagates_without_starting_the_proxy() {
    let env =
        Environment::new("version: 1\nproject: exit\nservices:\n  build: {command: 'exit 7'}\n");
    let output = env.run(&["up"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("7"));
    assert!(!env.path().join("state/proxy").exists());
}

#[test]
fn watcher_sessions_coexist_with_http_and_refuse_a_newer_running_proxy() {
    if parcela::process::on_path("caddy").is_none() {
        return;
    }
    let env = Environment::new(WATCHER);
    let web = env.path().join("web");
    fs::create_dir(&web).unwrap();
    fixtures::write_loopback(&web);
    fs::write(web.join("parcela.yaml"), "version: 1\nproject: web\nservices:\n  web:\n    command: python3 loopback.py\n    http: {healthcheck: /}\n").unwrap();
    let ports: Vec<_> = (30000..32767)
        .filter_map(|port| std::net::TcpListener::bind(("127.0.0.1", port)).ok())
        .take(2)
        .collect();
    let proxy_port = ports[0].local_addr().unwrap().port().to_string();
    let web_port = ports[1].local_addr().unwrap().port().to_string();
    drop(ports);
    env.success(&["proxy", "start", "--port", &proxy_port]);
    let started = env.run_at(&web, &["up", "--detach", "--backend-port", &web_port]);
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    let metadata = env.path().join("state/proxy/router.json");
    let original = fs::read(&metadata).unwrap();
    let mut older: Value = serde_json::from_slice(&original).unwrap();
    older["protocol"] = serde_json::json!(parcela::proxy::router::PROTOCOL + 1);
    fs::write(&metadata, serde_json::to_vec(&older).unwrap()).unwrap();
    let watcher_doctor = env.run(&["doctor"]);
    assert!(!watcher_doctor.status.success());
    let http_doctor = env.run_at(&web, &["doctor"]);
    assert!(
        http_doctor.status.success(),
        "{}",
        String::from_utf8_lossy(&http_doctor.stdout)
    );
    let refused = env.run(&["up", "--detach"]);
    fs::write(&metadata, &original).unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("running proxy cannot read watcher-only sessions")
    );
    older["token"] = serde_json::json!(uuid::Uuid::new_v4().to_string());
    fs::write(&metadata, serde_json::to_vec(&older).unwrap()).unwrap();
    let unverified = env.run(&["up", "--detach"]);
    fs::write(&metadata, &original).unwrap();
    assert!(
        !unverified.status.success(),
        "a live proxy with unverifiable ownership must not be treated as absent"
    );
    assert!(env.success(&["status", "--current"])["recorded_session"].is_null());
    env.success(&["up", "--detach"]);
    let status = env.run_at(&web, &["status", "--current"]);
    assert!(status.status.success());
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["state"], "ready");
    assert_eq!(status["live"]["route_published"], true);
    env.success(&["down"]);
    let status: Value =
        serde_json::from_slice(&env.run_at(&web, &["status", "--current"]).stdout).unwrap();
    assert_eq!(status["state"], "ready");
}

#[test]
fn watcher_doctor_and_up_both_refuse_an_unverified_live_proxy() {
    let env = Environment::new(WATCHER);
    let proxy = env.path().join("state/proxy");
    parcela::state::private::directory(&proxy).unwrap();
    let _owner = parcela::state::private::Lock::acquire(&proxy.join("owner.lock")).unwrap();
    let output = env.run(&["doctor", "--caddy", "/nonexistent/caddy"]);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!output.status.success(), "{report}");
    assert_eq!(report["ready"], false);
    assert!(report["checks"].as_array().unwrap().iter().any(|check| {
        check["name"] == "proxy"
            && check["ok"] == false
            && check["detail"]
                .as_str()
                .unwrap()
                .contains("cannot be verified")
    }));
    assert!(!env.path().join("state/registry.sqlite3").exists());
    let output = env.run(&["up", "--detach"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot be verified"));
    assert!(env.success(&["status", "--current"])["recorded_session"].is_null());
}

#[test]
fn invalid_http_to_watcher_restart_preserves_the_running_generation_and_setup() {
    if parcela::process::on_path("caddy").is_none() {
        return;
    }
    let config = "version: 1\nproject: watcher\nhooks:\n  setup: {command: 'echo setup >> setup-count'}\nservices:\n  web:\n    command: python3 loopback.py\n    http: {healthcheck: /}\n";
    let env = Environment::new(config);
    fixtures::write_loopback(env.path());
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    env.success(&["proxy", "start", "--port", &port]);
    let first = env.success(&["up", "--detach"]);
    let pid = env.success(&["status", "--current"])["processes"][0]["pid"].clone();
    fs::write(env.path().join("parcela.yaml"), WATCHER).unwrap();
    for flags in [
        vec!["--lan"],
        vec!["--lan-ip", "192.0.2.1"],
        vec!["--tailscale"],
        vec!["--domain", "dev.example.com"],
        vec!["--backend-port", "31010"],
    ] {
        let mut args = vec!["restart", "--detach", "--setup"];
        args.extend(flags);
        let refused = env.run(&args);
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("need an HTTP service"));
        let status = env.success(&["status", "--current"]);
        assert_eq!(status["state"], "ready", "{status}");
        assert_eq!(status["processes"][0]["pid"], pid);
        assert_eq!(
            status["recorded_session"]["token"],
            first["session"]["token"]
        );
        assert_eq!(status["live"]["route_published"], true);
    }
    fs::write(env.path().join("parcela.yaml"), config).unwrap();
    env.success(&["restart", "--detach"]);
    assert_eq!(
        fs::read_to_string(env.path().join("setup-count")).unwrap(),
        "setup\n"
    );
}

#[test]
fn successful_setup_is_not_repeated_after_a_prestart_failure() {
    let env = Environment::new(
        "version: 1
project: retry
hooks:
  setup:
    command: echo seed >> setup-count
  prestart:
    command: test -f prepared
services:
  worker:
    command: exec sleep 300
",
    );
    let failed = env.run(&["up", "--detach"]);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("hooks.prestart failed"));
    fs::write(env.path().join("prepared"), "").unwrap();
    env.success(&["up", "--detach"]);
    assert_eq!(
        fs::read_to_string(env.path().join("setup-count")).unwrap(),
        "seed\n"
    );
}

#[test]
fn a_worker_that_exits_before_its_probe_passes_does_not_make_the_run_ready() {
    let env = Environment::new(
        "version: 1
project: checked
readiness_timeout_seconds: 4
services:
  worker:
    command: exit 0
    healthcheck: exit 1
  sibling:
    command: exec sleep 300
",
    );
    let failed = env.run(&["up", "--detach"]);
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("worker exited with code 0"));
}

#[test]
fn a_failing_hook_stops_the_start_and_says_which_and_how() {
    let env = Environment::new(
        "version: 1\nproject: hooks\nreadiness_timeout_seconds: 5\nhooks:\n  prestart:\n    command: echo preparing; exit 3\nservices:\n  build:\n    command: exec sleep 300\n",
    );
    let up = env.run(&["up", "--detach"]);
    assert!(!up.status.success());
    let stderr = String::from_utf8_lossy(&up.stderr);
    assert!(stderr.contains("prestart | preparing"), "{stderr}");
    assert!(
        stderr.contains("hooks.prestart failed with exit code 3"),
        "{stderr}"
    );
    assert_eq!(env.success(&["status", "--current"])["state"], "stopped");
}

/// A `stop` command that fails is retried by the next `down`, as parcela.yaml has it then: one
/// that keeps failing once left the environment impossible to stop or start again.
#[test]
fn a_failed_stop_command_is_retried_as_fixed_in_the_configuration() {
    let config = r#"version: 1
project: stopping
readiness_timeout_seconds: 5
data:
  files: [sample.txt]
hooks:
  setup: {command: 'echo sample > "$PARCELA_DATA_DIR/sample.txt"'}
services:
  build:
    command: exec sleep 300
    stop: echo stopping; exit 4
"#;
    let env = Environment::new(config);
    env.success(&["up", "--detach"]);
    for _ in 0..2 {
        let down = env.run(&["down"]);
        assert!(!down.status.success());
        let stderr = String::from_utf8_lossy(&down.stderr);
        assert!(
            stderr.contains("services.build.stop failed with exit code 4"),
            "{stderr}"
        );
        let status = env.success(&["status", "--current"]);
        assert_eq!(status["recorded_session"]["status"], "interrupted");
        let blocked = env.run(&["snapshot", "baseline"]);
        assert!(!blocked.status.success());
        assert!(String::from_utf8_lossy(&blocked.stderr).contains("parcela down"));
        assert_eq!(status["state"], "interrupted");
        assert_eq!(status["recovery"], "finish_stop");
        let error = status["diagnostic"].as_str().unwrap();
        assert!(
            error.contains("services.build.stop failed with exit code 4"),
            "{error}"
        );
        assert!(error.contains("parcela down"), "{error}");
    }
    fs::write(
        env.path().join("parcela.yaml"),
        config.replace("echo stopping; exit 4", "echo stopped"),
    )
    .unwrap();
    assert_eq!(env.success(&["down"])["state"], "stopped");
    let status = env.success(&["status", "--current"]);
    assert_eq!(status["recorded_session"]["status"], "stopped");
    assert_eq!(status["state"], "stopped");
    assert!(status["diagnostic"].is_null());
    env.success(&["snapshot", "baseline"]);
    env.success(&["up", "--detach"]);
    assert_eq!(env.success(&["down"])["state"], "stopped");
}

#[test]
fn wait_observes_a_real_start_without_cancelling_it_at_the_deadline() {
    let env = Environment::new(
        "version: 1\nproject: wait\nservices:\n  build:\n    command: 'touch started; exec sleep 60'\n    healthcheck: test -f proceed\n",
    );
    assert_eq!(env.run(&["wait", "--timeout", "0"]).status.code(), Some(2));
    assert_eq!(env.run(&["wait"]).status.code(), Some(1));
    assert!(!env.path().join("state").exists());
    env.success(&["register"]);
    let stopped = env.run(&["wait"]);
    assert_eq!(stopped.status.code(), Some(1));
    let row: Value = serde_json::from_slice(&stopped.stdout).unwrap();
    assert_eq!(row["state"], "stopped");
    assert_eq!(row["timed_out"], false);
    assert!(!env.path().join("started").exists());
    std::thread::scope(|scope| {
        let startup = scope.spawn(|| env.success(&["up", "--detach", "--no-share"]));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !env.path().join("started").exists() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let timeout = env.run(&["wait", "--timeout", "1"]);
        fs::write(env.path().join("proceed"), "").unwrap();
        let ready = env.success(&["wait", "--timeout", "5"]);
        let run = startup.join().unwrap();
        assert_eq!(timeout.status.code(), Some(124), "{timeout:?}");
        let row: Value = serde_json::from_slice(&timeout.stdout).unwrap();
        assert_eq!(row["state"], "starting");
        assert_eq!(row["timed_out"], true);
        assert!(row["diagnostic"].as_str().unwrap().contains("logs"));
        assert_eq!(ready["ready"], true);
        assert_eq!(ready["state"], "ready");
        assert_eq!(ready["timed_out"], false);
        assert!(ready.get("recorded_session").is_none());
        assert_eq!(
            ready["workspace"]["generation"],
            run["session"]["generation"]
        );
        assert!(ready["url"].is_null());
    });
}
