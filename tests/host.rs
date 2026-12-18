use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;

fn cli(config: &Path, state: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--state-dir")
        .arg(state)
        .env("PARCELA_CONFIG", config)
        .env("DO_NOT_TRACK", "1")
        .env_remove("PARCELA_DOMAIN")
        .env_remove("PARCELA_DOMAIN_PORT")
        .env_remove("PARCELA_HTTPS_PORT")
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(1));
    String::from_utf8(output.stderr.clone()).unwrap()
}

#[test]
fn config_sets_reads_and_clears_host_settings() {
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("home/parcela/config.yaml");
    let state = temp.path().join("state");
    let run = |args: &[&str]| cli(&config, &state, args);

    assert_eq!(
        stdout(&run(&["config", "path"])).trim(),
        format!("{:?}", config.display().to_string())
    );
    assert!(!run(&["config", "get", "sharing.domains"]).status.success());
    stdout(&run(&[
        "config",
        "add",
        "sharing.domains",
        "Tower.Example.com",
    ]));
    stdout(&run(&[
        "config",
        "add",
        "sharing.domains",
        "mb.example.org",
    ]));
    stdout(&run(&["config", "set", "sharing.domain_port", "1481"]));
    assert_eq!(
        stdout(&run(&["config", "get", "sharing.domains"])).trim(),
        "[\n  \"tower.example.com\",\n  \"mb.example.org\"\n]"
    );
    let list: serde_json::Value = serde_json::from_str(&stdout(&run(&["config"]))).unwrap();
    assert_eq!(
        list["sharing.domains"],
        serde_json::json!(["tower.example.com", "mb.example.org"])
    );
    assert_eq!(list["sharing.domain_port"], 1481);
    assert_eq!(list["sharing.lan"], serde_json::Value::Null);
    assert_eq!(list["proxy.port"], serde_json::Value::Null);
    assert!(fs::read_to_string(&config).unwrap().contains(
        "sharing:\n  domains: [\"tower.example.com\",\"mb.example.org\"]\n  domain_port: 1481\n"
    ));

    assert!(stderr(&run(&["config", "set", "sharing.funnel", "true"])).contains("unknown key"));
    assert!(stderr(&run(&["config", "set", "proxy.port", "0"])).contains("between 1 and 65535"));
    assert!(
        stderr(&run(&["config", "add", "sharing.domains", "a.localhost"])).contains(".localhost")
    );
    stdout(&run(&[
        "config",
        "remove",
        "sharing.domains",
        "tower.example.com",
    ]));
    stdout(&run(&["config", "unset", "sharing.domains"]));
    let list: serde_json::Value = serde_json::from_str(&stdout(&run(&["config"]))).unwrap();
    let set: Vec<_> = list
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, value)| {
            !value.is_null() && value.as_array().is_none_or(|items| !items.is_empty())
        })
        .map(|(key, _)| key.as_str())
        .collect();
    assert!(set.is_empty(), "{set:?}");
}

#[test]
fn up_takes_the_host_domain_and_refuses_an_invalid_host_config() {
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("config.yaml");
    let state = temp.path().join("state");
    let checkout = temp.path().join("notes");
    fs::create_dir(&checkout).unwrap();
    fs::write(
        checkout.join("parcela.yaml"),
        "version: 1\nproject: notes\nservices: {web: {command: sleep 60, http: {healthcheck: /}}}\n",
    )
    .unwrap();
    // Preflight refuses the proxy's own port, so nothing starts.
    let up = |flags: &[&str]| {
        let mut args = vec![
            "--path",
            checkout.to_str().unwrap(),
            "up",
            "--backend-port",
            "1443",
        ];
        args.extend_from_slice(flags);
        stderr(&cli(&config, &state, &args))
    };

    assert!(up(&["--domain-port", "1481"]).contains("--domain-port requires --domain"));
    fs::write(&config, "sharing:\n  domains: [tower.example.com]\n").unwrap();
    let error = up(&["--domain-port", "1481"]);
    assert!(!error.contains("--domain-port requires"), "{error}");

    fs::write(&config, "sharing:\n  funnel: true\n").unwrap();
    let error = up(&[]);
    assert!(
        error.contains("invalid") && error.contains("config.yaml"),
        "{error}"
    );
}

#[test]
fn relay_status_reports_without_changing_anything() {
    let temp = TempDir::new().unwrap();
    let state = temp.path().join("state");
    let output = cli(
        &temp.path().join("config.yaml"),
        &state,
        &["relay", "--json"],
    );
    let report: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["proxy_port"], 1443);
    assert!(report["target"].is_u64());
    assert!(report["installed"].is_boolean() && report["location"].is_string());
    assert!(report["lan"].is_null() || report["lan"]["interface"].is_string());
    assert!(!state.exists(), "status writes no state");
}

#[test]
fn proxy_port_and_caddy_come_from_the_host_config() {
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("config.yaml");
    let state = temp.path().join("state");
    let run = |args: &[&str]| cli(&config, &state, args);
    let target = || -> serde_json::Value {
        serde_json::from_str::<serde_json::Value>(&stdout(&run(&["relay", "--json"]))).unwrap()
            ["proxy_port"]
            .clone()
    };
    assert_eq!(target(), 1443);
    stdout(&run(&["config", "set", "proxy.port", "24999"]));
    assert_eq!(target(), 24999, "a stopped proxy starts on the new port");
    let error = stderr(&run(&["proxy", "start", "--port", "24998"]));
    assert!(error.contains("proxy.port is 24999"), "{error}");
    stdout(&run(&["config", "unset", "proxy.port"]));
    assert_eq!(target(), 1443);

    fs::write(&config, "proxy:\n  caddy: /nonexistent/caddy\n").unwrap();
    let doctor = run(&["doctor", "--json"]);
    let report = String::from_utf8_lossy(&doctor.stdout);
    assert!(report.contains("/nonexistent/caddy"), "{report}");
}

#[test]
fn trust_export_and_print_need_a_certificate_and_change_nothing() {
    let temp = TempDir::new().unwrap();
    let state = temp.path().join("state");
    let config = temp.path().join("config.yaml");
    for flag in ["--export", "--print"] {
        let error = stderr(&cli(&config, &state, &["trust", flag]));
        assert!(error.contains("no certificate authority yet"), "{error}");
    }
    let error = stderr(&cli(&config, &state, &["trust", "--remove"]));
    assert!(error.contains("requires a terminal"), "{error}");
}

#[cfg(target_os = "macos")]
#[test]
fn autostart_writes_and_removes_a_launch_agent() {
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("config.yaml");
    let state = temp.path().join("state");
    let agent = temp
        .path()
        .join("Library/LaunchAgents/org.parcela.autostart.plist");
    let run = |args: &[&str]| -> serde_json::Value {
        let output = Command::new(env!("CARGO_BIN_EXE_parcela"))
            .args(["--state-dir", state.to_str().unwrap(), "--json"])
            .args(args)
            .env("HOME", temp.path())
            .env("PARCELA_CONFIG", &config)
            .env("DO_NOT_TRACK", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    assert_eq!(run(&["autostart"])["enabled"], false);
    assert_eq!(run(&["autostart", "enable"])["enabled"], true);
    let plist = fs::read_to_string(&agent).unwrap();
    assert!(
        plist.contains("<string>autostart</string><string>run</string>"),
        "{plist}"
    );
    assert_eq!(
        run(&["autostart", "run"])["environments"],
        serde_json::json!([])
    );
    assert_eq!(run(&["autostart", "disable"])["enabled"], false);
    assert!(!agent.exists());
}

#[test]
fn devices_are_approved_and_revoked_from_the_cli() {
    use parcela::proxy::devices::{Ask, answer};
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("config.yaml");
    let state = temp.path().join("state");
    let run = |args: &[&str]| cli(&config, &state, args);
    let listed = |run: &dyn Fn(&[&str]) -> Output| -> serde_json::Value {
        serde_json::from_str(&stdout(&run(&["devices", "--json"]))).unwrap()
    };
    assert_eq!(listed(&run)["devices"], serde_json::json!([]));
    let ask = |host| Ask {
        lan_scope: Some("env:web:direct"),
        host,
        navigation: true,
        user_agent: "Phone",
        address: "192.168.1.30",
        ..Ask::default()
    };
    for host in ["shop.local", "api-shop.local"] {
        assert_eq!(answer(&state, &ask(host)).unwrap().status, 403);
    }
    let devices = listed(&run)["devices"].as_array().unwrap().clone();
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().all(|device| device["standing"] == "pending"));
    assert!(
        devices
            .iter()
            .all(|device| device.get("token_sha256").is_none())
    );
    let first = devices[0]["id"].as_str().unwrap();
    let second = devices[1]["id"].as_str().unwrap();
    let approved: serde_json::Value =
        serde_json::from_str(&stdout(&run(&["devices", "approve", first]))).unwrap();
    assert_eq!(approved["standing"], "approved");
    assert_eq!(listed(&run)["devices"][1]["standing"], "pending");
    assert!(!run(&["devices", "deny", first]).status.success());
    stdout(&run(&["devices", "deny", second]));
    assert_eq!(listed(&run)["devices"].as_array().unwrap().len(), 1);
    assert!(!run(&["devices", "approve", second]).status.success());
    assert_eq!(answer(&state, &ask("api-shop.local")).unwrap().status, 403);
    let error = stderr(&run(&["devices", "approve", "missing"]));
    assert!(error.contains("no device missing"), "{error}");
    stdout(&run(&["devices", "revoke", first]));
    assert_eq!(listed(&run)["devices"].as_array().unwrap().len(), 1);
    let revoked: serde_json::Value =
        serde_json::from_str(&stdout(&run(&["devices", "revoke", "--all"]))).unwrap();
    assert_eq!(revoked["revoked"], 1);
    let usage = run(&["devices", "revoke"]);
    assert_eq!(usage.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&usage.stderr).contains("<ID>"));
}

#[test]
fn a_busy_configured_proxy_port_points_to_the_setting_that_wins() {
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("config.yaml");
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    fs::write(&config, format!("proxy:\n  port: {port}\n")).unwrap();
    let report = cli(&config, &temp.path().join("state"), &["doctor", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
    let proxy = json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["name"] == "proxy")
        .unwrap();
    assert_eq!(proxy["ok"], false);
    assert!(
        proxy["detail"]
            .as_str()
            .unwrap()
            .contains(&format!("{port} (proxy.port)"))
    );
    let candidate: u16 = proxy["fix"]
        .as_str()
        .unwrap()
        .strip_prefix("parcela config set proxy.port ")
        .unwrap()
        .parse()
        .unwrap();
    assert_ne!(port, candidate);
    assert!(std::net::TcpListener::bind(("127.0.0.1", candidate)).is_ok());
    assert!(!temp.path().join("state").exists());
    assert_eq!(
        fs::read_to_string(config).unwrap(),
        format!("proxy:\n  port: {port}\n")
    );
}

#[test]
fn an_automatic_endpoint_cannot_take_the_explicit_default_port() {
    let temp = TempDir::new().unwrap();
    let config = temp.path().join("config.yaml");
    // Keep the fixture below ephemeral ports used concurrently by the OS and other tests.
    let listener = (18000..19000)
        .find_map(|port| std::net::TcpListener::bind(("127.0.0.1", port)).ok())
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    fs::write(&config, format!("ports:\n  backend: {port}-{port}\n")).unwrap();
    fs::write(
        temp.path().join("parcela.yaml"),
        "version: 1
project: example
services:
  api: {command: unused, http: {subdomain: api, healthcheck: /}}
  web: {command: unused, http: {healthcheck: /}}
",
    )
    .unwrap();
    drop(listener);
    // Only the requested port is in range. The automatic allocation must report
    // exhaustion, never claim that port and then blame another process for using it.
    let error = stderr(&cli(
        &config,
        &temp.path().join("state"),
        &[
            "--path",
            temp.path().to_str().unwrap(),
            "up",
            "--backend-port",
            &port.to_string(),
        ],
    ));
    assert!(error.contains("no free backend port"), "{error}");
}

#[test]
fn environment_limit_is_atomic_across_projects_and_covers_workers() {
    struct Runs(TempDir);
    impl Runs {
        fn run(&self, args: &[&str]) -> Output {
            let root = self.0.path();
            cli(&root.join("config.yaml"), &root.join("state"), args)
        }
        fn json(&self, args: &[&str]) -> serde_json::Value {
            serde_json::from_str(&stdout(&self.run(args))).unwrap()
        }
    }
    impl Drop for Runs {
        fn drop(&mut self) {
            let _ = self.run(&["down", "--all-projects"]);
        }
    }
    let runs = Runs(TempDir::new().unwrap());
    const KEY: &str = "limits.environments";
    assert!(runs.json(&["config"])[KEY].is_null());
    assert!(stderr(&runs.run(&["config", "set", KEY, "0"])).contains(KEY));
    runs.json(&["config", "set", KEY, "1"]);
    for name in ["north", "south"] {
        let path = runs.0.path().join(name);
        fs::create_dir(&path).unwrap();
        fs::write(
            path.join("parcela.yaml"),
            format!(
                "version: 1\nproject: {name}\nservices:\n  worker: {{command: exec sleep 90}}\n"
            ),
        )
        .unwrap();
        let path = path.to_str().unwrap();
        let plan = runs.json(&["--path", path, "context"]);
        assert_eq!(plan["environment_limit"], 1);
        assert_eq!(plan["active_environments"], 0);
        runs.json(&["--path", path, "register"]);
    }
    let start = |name: &str| runs.run(&["-w", name, "up", "--detach", "--no-share"]);
    let (north, south) = std::thread::scope(|scope| {
        let first = scope.spawn(|| start("north"));
        let other = start("south");
        (first.join().unwrap(), other)
    });
    let (winner, loser, started, refused) = if north.status.success() {
        ("north", "south", north, south)
    } else {
        ("south", "north", south, north)
    };
    stdout(&started);
    let error = stderr(&refused);
    assert!(error.contains(KEY), "{error}");
    let plan = runs.json(&["-w", loser, "context"]);
    assert_eq!(plan["active_environments"], 1);
    assert_eq!(plan["minimum_backend_ports"], 0);
    stdout(&start(winner));
    let restarted = runs.json(&["-w", winner, "restart", "--detach", "--no-share"]);
    assert_eq!(restarted["live"]["state"], "ready");

    // Freeze the interval between generations without racing the detached
    // launcher. Its lock must be free again after the successful restart.
    let current = runs.json(&["-w", winner, "context"]);
    let path = Path::new(current["runtime_dir"].as_str().unwrap()).join("slot.lock");
    assert!(path.is_file());
    let slot = parcela::state::private::Lock::acquire(&path).unwrap();
    assert_eq!(
        runs.json(&["-w", loser, "context"])["active_environments"],
        1
    );
    runs.json(&["-w", winner, "down"]);
    assert_eq!(
        runs.json(&["-w", loser, "context"])["active_environments"],
        1
    );
    assert!(stderr(&start(loser)).contains(KEY));
    stdout(&start(winner));
    assert_eq!(
        runs.json(&["-w", loser, "context"])["active_environments"],
        1
    );

    // If the launcher exits before starting the replacement, an unlocked
    // marker from a previous restart must not reserve a slot.
    runs.json(&["-w", winner, "down"]);
    drop(slot);
    assert_eq!(
        runs.json(&["-w", loser, "context"])["active_environments"],
        0
    );
    stdout(&start(loser));

    runs.json(&["config", "unset", KEY]);
    stdout(&start(winner));
    let plan = runs.json(&["-w", winner, "context"]);
    assert_eq!(plan["active_environments"], 2);
    assert!(plan["environment_limit"].is_null());

    // Lowering the cap neither evicts existing owners nor takes a target down
    // for a restart that is known to exceed the new cap.
    let before = runs.json(&["-w", winner, "status"]);
    runs.json(&["config", "set", KEY, "1"]);
    let restart = runs.run(&["-w", winner, "restart", "--detach", "--no-share"]);
    assert!(stderr(&restart).contains(KEY));
    let after = runs.json(&["-w", winner, "status"]);
    assert_eq!(before["live"]["owner_pid"], after["live"]["owner_pid"]);
    assert_eq!(after["state"], "ready");
}
