//! The background proxy, driven through the CLI against real Caddy on explicit high ports.
mod fixtures;

use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

fn caddy() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|directory| directory.join("caddy"))
        .find(|candidate| candidate.is_file())
}

fn free_port() -> u16 {
    // A fixture that restarts Caddy briefly releases its port. Never assign
    // that port to another fixture or an ephemeral client in the meantime.
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(17000);
    loop {
        let port = NEXT.fetch_add(1, Ordering::Relaxed);
        assert!(port < 18000, "test listener range exhausted");
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn cli(state: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--state-dir")
        .arg(state)
        .env_remove("PARCELA_HTTPS_PORT")
        .args(args)
        .output()
        .unwrap()
}

fn json_of(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn alive(pid: u64) -> bool {
    // SAFETY: signal 0 only checks that the PID exists.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

/// Stops whatever proxy the test started, even when an assertion fails.
struct Proxy {
    _t: TempDir,
    state: PathBuf,
}
impl Proxy {
    fn new() -> Self {
        let t = TempDir::new().unwrap();
        let state = t.path().join("state");
        Self { _t: t, state }
    }
}
impl Drop for Proxy {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "fixture proxy log: {}",
                fs::read_to_string(self.state.join("proxy/proxy.log")).unwrap_or_default()
            );
        }
        cli(&self.state, &["proxy", "stop"]);
    }
}

#[test]
fn the_saved_profile_beats_the_default_and_parcela_https_port_only_replaces_the_default() {
    let t = TempDir::new().unwrap();
    let state = t.path().join("state");
    let status = cli(&state, &["--json", "server"]);
    assert_eq!(status.status.code(), Some(1));
    assert_eq!(json_of(&status)["account"]["state_dir"], json!(state));
    assert!(json_of(&status).get("dashboard_url").is_none());
    assert!(!state.exists());
    let status = cli(&state, &["--json", "proxy", "status"]);
    assert_eq!(status.status.code(), Some(1));
    assert_eq!(json_of(&status)["front_door"], json!({"https": 1443}));
    let overridden = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--state-dir")
        .arg(&state)
        .env("PARCELA_HTTPS_PORT", "4433")
        .args(["--json", "proxy", "status"])
        .output()
        .unwrap();
    assert_eq!(json_of(&overridden)["url"], "https://<name>.localhost:4433");
    assert!(!state.exists(), "status creates no state");
    let print = cli(&state, &["trust", "--print"]);
    assert_eq!(print.status.code(), Some(1));
    assert!(stderr(&print).ends_with("start the proxy with `parcela server start`\n"));
    assert!(!state.exists(), "trust --print creates no state");

    parcela::proxy::frontdoor::FrontDoor::on(2000)
        .save(&state)
        .unwrap();
    let saved = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--state-dir")
        .arg(&state)
        .env("PARCELA_HTTPS_PORT", "4433")
        .args(["--json", "proxy", "status"])
        .output()
        .unwrap();
    assert_eq!(json_of(&saved)["url"], "https://<name>.localhost:2000");
}

#[test]
fn nonterminal_trust_refuses_before_creating_state_or_starting_a_backend() {
    let proxy = Proxy::new();
    let output = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--state-dir")
        .arg(&proxy.state)
        .args(["trust", "--caddy", "/not-a-trust-backend"])
        .env("PATH", "")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("requires a terminal"),
        "{}",
        stderr(&output)
    );
    assert!(!proxy.state.exists(), "refused trust must not create state");
}

#[test]
fn ui_starts_a_personal_server_without_a_project_and_status_does_not_issue_a_ticket() {
    if caddy().is_none() {
        eprintln!("skipped: caddy is not on PATH");
        return;
    }
    let proxy = Proxy::new();
    let port = free_port();
    let ui = || {
        Command::new(env!("CARGO_BIN_EXE_parcela"))
            .current_dir(proxy.state.parent().unwrap())
            .arg("--state-dir")
            .arg(&proxy.state)
            .env("PARCELA_HTTPS_PORT", port.to_string())
            .args(["--json", "ui"])
            .output()
            .unwrap()
    };
    let first = ui();
    assert!(first.status.success(), "{}", stderr(&first));
    let url = format!("https://parcela-dashboard.localhost:{port}");
    assert!(
        json_of(&first)["url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{url}/_parcela/login#"))
    );
    let status = || json_of(&cli(&proxy.state, &["--json", "server"]));
    let ticket = proxy.state.join("proxy/dashboard-login.json");
    let original = fs::read(&ticket).unwrap();
    let report = status();
    assert_eq!(fs::read(ticket).unwrap(), original);
    assert_eq!(report["dashboard_url"], url);
    assert!(!report.to_string().contains("login#"));
    let second = ui();
    assert!(second.status.success(), "{}", stderr(&second));
    assert_ne!(json_of(&first)["url"], json_of(&second)["url"]);
    assert_eq!(status()["pid"], report["pid"]);
    assert!(cli(&proxy.state, &["server", "stop"]).status.success());
    assert_eq!(status()["running"], false);
}

#[test]
fn proxy_start_runs_in_the_background_until_proxy_stop() {
    let Some(caddy) = caddy() else {
        eprintln!("skipped: caddy is not on PATH");
        return;
    };
    let proxy = Proxy::new();
    let port = free_port();
    let caddy = caddy.to_str().unwrap();
    let started = cli(
        &proxy.state,
        &[
            "--json",
            "server",
            "start",
            "--port",
            &port.to_string(),
            "--caddy",
            caddy,
        ],
    );
    assert!(started.status.success(), "{}", stderr(&started));
    let started = json_of(&started);
    assert_eq!(started["running"], true);
    assert_eq!(started["already_running"], false);
    assert_eq!(started["front_door"], json!({"https": port}));
    assert_eq!(started["url"], format!("https://<name>.localhost:{port}"));
    assert_eq!(started["version"], env!("PARCELA_VERSION"));
    let pid = started["pid"].as_u64().unwrap();
    let caddy_pid = started["caddy_pid"].as_u64().unwrap();
    assert!(alive(pid) && alive(caddy_pid));
    assert_eq!(
        fs::read_to_string(proxy.state.join("proxy/frontdoor.json"))
            .map(|text| serde_json::from_str::<Value>(&text).unwrap())
            .unwrap(),
        json!({"https": port})
    );
    assert!(
        TcpListener::bind(("127.0.0.1", port)).is_err(),
        "Caddy listens on the chosen port"
    );

    let server = cli(&proxy.state, &["--json", "server"]);
    assert!(server.status.success());
    let report = json_of(&server);
    assert_eq!(report["pid"], pid);
    assert_eq!(
        report["dashboard_url"],
        format!("https://parcela-dashboard.localhost:{port}")
    );
    assert!(report["account"]["uid"].is_number());
    let status = cli(&proxy.state, &["--json", "proxy", "status"]);
    assert!(status.status.success());
    assert_eq!(json_of(&status)["pid"], pid);

    let print = cli(&proxy.state, &["trust", "--print"]);
    assert!(print.status.success(), "{}", stderr(&print));
    let certificate = proxy
        .state
        .canonicalize()
        .unwrap()
        .join("proxy/data/pki/authorities/local/root.crt");
    assert_eq!(
        String::from_utf8_lossy(&print.stdout),
        format!(
            "{}\n",
            proxy
                .state
                .join("proxy/data/pki/authorities/local/root.crt")
                .display()
        )
    );
    assert!(certificate.is_file());

    let again = json_of(&cli(&proxy.state, &["--json", "proxy", "start"]));
    assert_eq!(again["already_running"], true);
    assert_eq!(again["pid"], pid);

    let other = free_port();
    let conflict = cli(
        &proxy.state,
        &["proxy", "start", "--port", &other.to_string()],
    );
    assert!(!conflict.status.success());
    assert_eq!(
        stderr(&conflict),
        format!(
            "parcela: the proxy is already running with HTTPS on :{port}; switch with `parcela server restart --port {other}`\n"
        )
    );

    let stopped = json_of(&cli(&proxy.state, &["--json", "proxy", "stop"]));
    assert_eq!(stopped["stopped"], true);
    // `proxy stop` waited for both; kill(0) also sees an exited process until it is reaped.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while alive(pid) || alive(caddy_pid) {
        assert!(std::time::Instant::now() < deadline, "proxy outlived stop");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        cli(&proxy.state, &["proxy", "status"]).status.code(),
        Some(1)
    );
    assert_eq!(
        json_of(&cli(&proxy.state, &["--json", "proxy", "stop"]))["stopped"],
        false
    );
}

#[test]
fn a_busy_port_fails_naming_its_holder_and_keeps_the_saved_profile() {
    let Some(caddy) = caddy() else {
        eprintln!("skipped: caddy is not on PATH");
        return;
    };
    let proxy = Proxy::new();
    let foreign = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = foreign.local_addr().unwrap().port();
    let failed = cli(
        &proxy.state,
        &[
            "proxy",
            "start",
            "--port",
            &port.to_string(),
            "--caddy",
            caddy.to_str().unwrap(),
        ],
    );
    assert_eq!(failed.status.code(), Some(1));
    let message = stderr(&failed);
    assert!(
        message.starts_with(&format!(
            "parcela: the proxy did not start: port {port} is already in use by "
        )) && message.ends_with("; choose another with `parcela config set proxy.port N`\n"),
        "{message}"
    );
    assert!(
        message.contains(&format!("(pid {})", std::process::id())),
        "{message}"
    );
    assert!(!proxy.state.join("proxy/frontdoor.json").exists());
    assert_eq!(foreign.local_addr().unwrap().port(), port);
}

#[test]
fn only_a_proxy_on_another_protocol_warns() {
    let Some(caddy) = caddy() else {
        eprintln!("skipped: caddy is not on PATH");
        return;
    };
    let proxy = Proxy::new();
    let port = free_port().to_string();
    let caddy = caddy.to_str().unwrap();
    let started = cli(
        &proxy.state,
        &["proxy", "start", "--port", &port, "--caddy", caddy],
    );
    assert!(started.status.success(), "{}", stderr(&started));
    let record = proxy.state.join("proxy/router.json");
    let rewrite = |version: &str, protocol: Option<u32>| {
        let mut router: Value =
            serde_json::from_str(&fs::read_to_string(&record).unwrap()).unwrap();
        router["version"] = json!(version);
        match protocol {
            Some(protocol) => router["protocol"] = json!(protocol),
            None => drop(router.as_object_mut().unwrap().remove("protocol")),
        }
        parcela::state::private::write_json(&record, &router).unwrap();
    };
    let status = || json_of(&cli(&proxy.state, &["--json", "proxy", "status"]));

    // Another release on the same protocol shares the proxy quietly.
    rewrite("0.0.2", Some(parcela::proxy::router::PROTOCOL));
    assert_eq!(status()["version_warning"], Value::Null);

    rewrite("0.0.3", Some(parcela::proxy::router::PROTOCOL + 1));
    assert_eq!(
        status()["version_warning"],
        format!(
            "the running proxy is from Parcela 0.0.3, newer than this {}; run `parcela upgrade`",
            env!("PARCELA_VERSION")
        )
    );

    rewrite("0.0.1", Some(parcela::proxy::router::PROTOCOL - 1));
    let warning = format!(
        "the running proxy is from Parcela 0.0.1, older than this {}; run `parcela server restart` to update it",
        env!("PARCELA_VERSION")
    );
    let before = status();
    assert_eq!(before["version_warning"], warning);
    let start = cli(&proxy.state, &["--json", "proxy", "start"]);
    assert!(start.status.success());
    assert_eq!(stderr(&start), format!("parcela: {warning}\n"));

    // A record this Parcela cannot read still restarts on the same port.
    rewrite("0.0.0", None);
    assert!(
        status()["error"]
            .as_str()
            .unwrap()
            .ends_with("is from Parcela \"0.0.0\"; run `parcela server restart`")
    );

    let restarted = cli(
        &proxy.state,
        &["--json", "proxy", "restart", "--caddy", caddy],
    );
    assert!(restarted.status.success(), "{}", stderr(&restarted));
    let restarted = json_of(&restarted);
    assert_eq!(restarted["version"], env!("PARCELA_VERSION"));
    assert_eq!(restarted["version_warning"], Value::Null);
    assert_ne!(restarted["pid"], before["pid"]);
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|directory| directory.join(program).is_file())
    })
}

/// Stops the environments before the proxy guard runs.
struct Environments<'a> {
    state: &'a Path,
    paths: Vec<PathBuf>,
}
impl Drop for Environments<'_> {
    fn drop(&mut self) {
        for path in &self.paths {
            Command::new(env!("CARGO_BIN_EXE_parcela"))
                .arg("--path")
                .arg(path)
                .arg("--state-dir")
                .arg(self.state)
                .arg("down")
                .output()
                .unwrap();
        }
    }
}

#[test]
fn parallel_ups_in_two_checkouts_start_one_proxy_and_both_urls_answer() {
    if !["caddy", "curl", "python3"]
        .iter()
        .all(|program| on_path(program))
    {
        eprintln!("skipped: needs caddy, curl and python3 on PATH");
        return;
    }
    let proxy = Proxy::new();
    let root = proxy._t.path().canonicalize().unwrap();
    let port = free_port();
    let manifest = "version: 1\nproject: notes\nservices: {web: {command: python3 loopback.py, http: {healthcheck: /}}}\n";
    let primary = root.join("notes");
    let preview = root.join("notes-preview");
    for path in [&primary, &preview] {
        fs::create_dir(path).unwrap();
        fixtures::write_loopback(path);
        fs::write(path.join("parcela.yaml"), manifest).unwrap();
    }
    let environments = Environments {
        state: &proxy.state,
        paths: vec![primary.clone(), preview.clone()],
    };
    let up = |path: &Path, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_parcela"))
            .arg("--path")
            .arg(path)
            .arg("--state-dir")
            .arg(&proxy.state)
            .env("PARCELA_HTTPS_PORT", port.to_string())
            .args(["--json", "up", "--detach"])
            .args(extra)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = up(&primary, &[]);
    let second = up(&preview, &["--name", "preview"]);
    let outputs = [
        first.wait_with_output().unwrap(),
        second.wait_with_output().unwrap(),
    ];
    for output in &outputs {
        assert!(output.status.success(), "{}", stderr(output));
    }
    let hint = format!("started the proxy on :{port}; run `parcela trust` to trust https://");
    assert_eq!(
        outputs
            .iter()
            .filter(|output| stderr(output).contains(&hint))
            .count(),
        1,
        "exactly one up starts the proxy"
    );
    let urls: Vec<String> = outputs
        .iter()
        .map(|output| {
            json_of(output)["session"]["public_url"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(
        urls,
        [
            format!("https://notes.localhost:{port}"),
            format!("https://preview-notes.localhost:{port}")
        ]
    );
    let daemons = Command::new("pgrep")
        .args([
            "-f",
            &format!(
                "{} server run",
                proxy.state.canonicalize().unwrap().display()
            ),
        ])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&daemons.stdout).lines().count(), 1);
    for url in &urls {
        let host = url
            .trim_start_matches("https://")
            .split(':')
            .next()
            .unwrap();
        let curl = Command::new("curl")
            .args([
                "--silent",
                "--insecure",
                "--max-time",
                "5",
                "--resolve",
                &format!("{host}:{port}:127.0.0.1"),
                "--output",
                "/dev/null",
                "--write-out",
                "%{http_code}",
                url,
            ])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&curl.stdout), "200", "{url}");
    }
    drop(environments);
}

#[test]
fn domain_names_answer_on_loopback_http_for_a_front_proxy_until_down() {
    if !["caddy", "curl", "python3"]
        .iter()
        .all(|program| on_path(program))
    {
        eprintln!("skipped: needs caddy, curl and python3 on PATH");
        return;
    }
    let proxy = Proxy::new();
    let checkout = proxy._t.path().canonicalize().unwrap().join("notes");
    fs::create_dir(&checkout).unwrap();
    // Answers with the forwarded headers and the hosts Parcela told it to allow.
    fixtures::write_loopback(&checkout);
    fs::write(
        checkout.join("echo.py"),
        "import http.server, os, sys\n\
         from loopback import Server\n\
         class H(http.server.BaseHTTPRequestHandler):\n\
         \x20   def do_GET(self):\n\
         \x20       body = '|'.join([self.headers.get('X-Forwarded-Proto', ''), self.headers.get('X-Forwarded-Host', ''), os.environ['PARCELA_SHARE_HOSTS']]).encode()\n\
         \x20       self.send_response(200); self.end_headers(); self.wfile.write(body)\n\
         Server(('127.0.0.1', int(sys.argv[1])), H).serve_forever()\n",
    )
    .unwrap();
    fs::write(
        checkout.join("parcela.yaml"),
        "version: 1\nproject: notes\nservices: {web: {command: python3 echo.py $PORT, http: {healthcheck: /}}}\n",
    )
    .unwrap();
    let environments = Environments {
        state: &proxy.state,
        paths: vec![checkout.clone()],
    };
    let https = free_port();
    let domain_port = free_port();
    let up = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--path")
        .arg(&checkout)
        .arg("--state-dir")
        .arg(&proxy.state)
        .env("PARCELA_HTTPS_PORT", https.to_string())
        .args(["--json", "up", "--detach", "--domain", "Dev.Example.com"])
        .args(["--domain", "mb.example.org"])
        .args(["--domain-port", &domain_port.to_string()])
        .output()
        .unwrap();
    assert!(up.status.success(), "{}", stderr(&up));
    let status = json_of(&cli(
        &proxy.state,
        &["--path", checkout.to_str().unwrap(), "status", "--current"],
    ));
    assert_eq!(
        status["live"]["endpoints"]["web"]["shared"],
        json!([
            "https://notes.dev.example.com",
            "https://notes.mb.example.org"
        ])
    );
    let get = |host: &str| {
        let curl = Command::new("curl")
            .args([
                "--silent",
                "--max-time",
                "5",
                "--write-out",
                "|%{http_code}",
            ])
            .args(["--header", &format!("Host: {host}")])
            .args(["--header", "X-Forwarded-Proto: https"])
            .arg(format!("http://127.0.0.1:{domain_port}/"))
            .output()
            .unwrap();
        String::from_utf8_lossy(&curl.stdout).into_owned()
    };
    let hosts = "notes.dev.example.com,notes.mb.example.org";
    assert_eq!(
        get("notes.dev.example.com"),
        format!("https|notes.dev.example.com|{hosts}|200")
    );
    assert_eq!(
        get("notes.mb.example.org"),
        format!("https|notes.mb.example.org|{hosts}|200")
    );
    assert!(get("other.dev.example.com").ends_with("|404"));
    drop(environments);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::net::TcpStream::connect(("127.0.0.1", domain_port)).is_ok() {
        assert!(
            std::time::Instant::now() < deadline,
            "domain listener outlived down"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

// Keep even disposable tickets, authorization headers and file URLs out of process listings.
fn private_curl(command: &mut Command, url: &str, headers: &[&str]) -> String {
    let mut child = command
        .args(["--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "url = {url:?}").unwrap();
    for header in headers {
        writeln!(input, "header = {header:?}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "curl: {}", output.status);
    String::from_utf8(output.stdout).unwrap()
}

// Exercise the same single-use exchange as the browser, including the explicit app grant.
fn dashboard_access(state: &Path, https: u16, app: &str) -> (String, String) {
    let dashboard = "parcela-dashboard.localhost";
    let post = |host: &str, path: &str, token: &str| {
        let origin = format!("https://{host}:{https}");
        private_curl(
            Command::new("curl")
                .args(["-sk", "--max-time", "5", "-X", "POST", "--resolve"])
                .arg(format!("{host}:{https}:127.0.0.1"))
                .args(["-w", "\n%{http_code}"]),
            &format!("{origin}/_parcela/{path}"),
            &[
                "X-Parcela-Action: 1",
                &format!("Origin: {origin}"),
                &format!("Authorization: Bearer {token}"),
            ],
        )
    };
    let url = json_of(&cli(state, &["ui"]))["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let ticket = url
        .strip_prefix(&format!("https://{dashboard}:{https}/_parcela/login#"))
        .unwrap();
    let response = post(dashboard, "login", ticket);
    let token = response
        .strip_suffix("\n200")
        .expect("redeem dashboard ticket");
    assert!(
        post(dashboard, "login", ticket).ends_with("\n401"),
        "ticket must expire after use"
    );
    let approval = post(dashboard, &format!("allow?host={app}"), token);
    let ticket = approval
        .strip_suffix("\n200")
        .unwrap()
        .strip_prefix(&format!("https://{app}:{https}/_parcela/login#"))
        .unwrap();
    let session = post(app, "login", ticket);
    let app_token = session.strip_suffix("\n200").expect("redeem app ticket");
    (
        format!("Authorization: Bearer {token}"),
        format!("Authorization: Bearer {app_token}"),
    )
}

#[test]
fn browser_offers_stay_local_and_page_actions_preserve_each_runs_sharing() {
    if !["caddy", "curl", "python3"]
        .iter()
        .all(|program| on_path(program))
    {
        eprintln!("skipped: needs caddy, curl and python3 on PATH");
        return;
    }
    let proxy = Proxy::new();
    let checkout = proxy._t.path().canonicalize().unwrap().join("notes");
    fs::create_dir(&checkout).unwrap();
    let https = free_port();
    let domain_port = free_port();
    fixtures::write_loopback(&checkout);
    fs::write(
        checkout.join("mailer.py"),
        "import http.server, os, subprocess, sys\n\
         from loopback import Server\n\
         class H(http.server.BaseHTTPRequestHandler):\n\
         \x20   def do_GET(self):\n\
         \x20       if self.path == '/send':\n\
         \x20           os.makedirs('mail', exist_ok=True)\n\
         \x20           open('mail/rich.html', 'w').write('<title>\\n Your sign-in link </title><a href=\"plain.html\">plain</a>')\n\
         \x20           open('mail/plain.html', 'w').write('plain text')\n\
         \x20           subprocess.run([os.environ['BROWSER'], 'file://' + os.path.abspath('mail/rich.html'), os.environ['PARCELA_URL'] + '/welcome?x=1'], check=True)\n\
         \x20       self.send_response(200); self.end_headers(); self.wfile.write(b'sent')\n\
         Server(('127.0.0.1', int(sys.argv[1])), H).serve_forever()\n",
    )
    .unwrap();
    fs::write(checkout.join("secret"), "secret").unwrap();
    fs::write(
        checkout.join("parcela.yaml"),
        "version: 1\nproject: notes\nservices: {web: {command: python3 mailer.py $PORT, http: {healthcheck: /}}}\n",
    )
    .unwrap();
    // A worktree nobody has started yet, which the page may start.
    let trial = checkout.with_file_name("trial");
    for args in [
        &["init", "--quiet", "--initial-branch", "main"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=Parcela Tests",
            "-c",
            "user.email=tests@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "fixture",
        ],
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            trial.to_str().unwrap(),
        ],
    ] {
        let git = Command::new("git")
            .arg("-C")
            .arg(&checkout)
            .args(args)
            .output()
            .unwrap();
        assert!(git.status.success(), "git {args:?}: {}", stderr(&git));
    }
    let environments = Environments {
        state: &proxy.state,
        paths: vec![checkout.clone(), trial.clone()],
    };
    // Sharing through the environment, so the proxy this run starts is spawned with it too.
    let up = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--path")
        .arg(&checkout)
        .arg("--state-dir")
        .arg(&proxy.state)
        .env("PARCELA_HTTPS_PORT", https.to_string())
        .env("PARCELA_DOMAIN", "dev.example.com")
        .env("PARCELA_DOMAIN_PORT", domain_port.to_string())
        .args(["--json", "up", "--detach"])
        .output()
        .unwrap();
    assert!(up.status.success(), "{}", stderr(&up));
    let unsigned = |method: &str, path: &str, headers: &[&str]| {
        let mut curl = Command::new("curl");
        curl.args(["--silent", "--insecure", "--max-time", "5", "--include"])
            .args(["--request", method])
            .args(["--resolve", &format!("notes.localhost:{https}:127.0.0.1")])
            .args([
                "--resolve",
                &format!("parcela-dashboard.localhost:{https}:127.0.0.1"),
            ]);
        private_curl(&mut curl, path, headers)
    };
    let shared = |method: &str, path: &str, headers: &[&str]| {
        let mut curl = Command::new("curl");
        curl.args(["--silent", "--max-time", "5", "--include"])
            .args(["--request", method])
            .args(["--header", "Host: notes.dev.example.com"]);
        private_curl(
            &mut curl,
            &format!("http://127.0.0.1:{domain_port}{path}"),
            headers,
        )
    };
    let body = |response: String| {
        response
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or_default()
            .to_owned()
    };
    let app = format!("https://notes.localhost:{https}");
    let (dashboard_token, app_token) = dashboard_access(&proxy.state, https, "notes.localhost");
    let dashboard = format!("https://parcela-dashboard.localhost:{https}");
    for path in [
        "/_parcela/opens",
        "/_parcela/logs?environment=missing",
        "/_parcela/environments",
        "/_parcela/files/id/file.html",
    ] {
        for headers in [vec![], vec![dashboard_token.as_str()]] {
            let response = unsigned("GET", &format!("{app}{path}"), &headers);
            assert!(response.starts_with("HTTP/2 401"), "{path}");
        }
    }
    for path in ["/api/status", "/_parcela/devices", "/_parcela/environments"] {
        assert!(
            unsigned("GET", &format!("{dashboard}{path}"), &[&app_token]).starts_with("HTTP/2 401")
        );
    }
    assert!(
        unsigned(
            "POST",
            &format!("{app}/_parcela/environments/x/start"),
            &["X-Parcela-Action: 1", &format!("Origin: {app}")]
        )
        .starts_with("HTTP/2 401")
    );
    let local = |method: &str, path: &str, headers: &[&str]| {
        let mut headers = headers.to_vec();
        headers.push(if path.starts_with(&dashboard) {
            &dashboard_token
        } else {
            &app_token
        });
        unsigned(method, path, &headers)
    };
    let get = |path: &str| local("GET", &format!("{app}{path}"), &[]);
    assert!(unsigned("GET", &format!("{app}/send"), &[]).ends_with("sent"));

    let opens: Value = serde_json::from_str(&body(get("/_parcela/opens"))).unwrap();
    let opens = opens["opens"].as_array().unwrap();
    assert_eq!(opens.len(), 2);
    let file = opens[0]["href"].as_str().unwrap().to_owned();
    assert_eq!(opens[0]["label"], "Your sign-in link");
    let id = opens[0]["id"].as_str().unwrap();
    assert!(file.starts_with("/_parcela/files/") && file.ends_with(&format!("/{id}/rich.html")));
    assert!(
        unsigned("GET", &format!("{app}/_parcela/files/{id}/rich.html"), &[])
            .starts_with("HTTP/2 401")
    );
    assert_eq!(
        opens[1]["href"], "/welcome?x=1",
        "a URL on its own host becomes a path"
    );
    let page = unsigned("GET", &format!("{app}{file}"), &[]);
    assert!(page.starts_with("HTTP/2 200"), "{page}");
    assert!(
        page.contains("content-security-policy: sandbox "),
        "opened files never run scripts on the app's origin: {page}"
    );
    assert!(page.ends_with("<a href=\"plain.html\">plain</a>"));
    let directory = file.trim_end_matches("rich.html");
    fs::write(checkout.join("mail/.env"), "TOKEN=1").unwrap();
    fs::write(checkout.join("mail/notes.yaml"), "token: 1").unwrap();
    assert!(get(&format!("{directory}plain.html")).ends_with("plain text"));
    for refused in ["..%2Fsecret", ".env", "notes.yaml"] {
        let response = get(&format!("{directory}{refused}"));
        assert!(response.starts_with("HTTP/2 404"), "{refused}: {response}");
    }
    let menu = get("/_parcela/");
    assert!(
        menu.starts_with("HTTP/2 200")
            && menu.contains("<script src=\"/_parcela/widget.js\" data-page>"),
        "{menu}"
    );

    // A domain name is read-only: no opened files, logs or actions, even when a client claims
    // loopback access, because Caddy replaces that header.
    assert!(
        shared("GET", "/", &[]).ends_with("sent"),
        "the run is shared"
    );
    let environment = json_of(&cli(
        &proxy.state,
        &["--path", checkout.to_str().unwrap(), "status", "--current"],
    ))["workspace"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let restart = format!("/_parcela/environments/{environment}/restart");
    for path in [
        "/_parcela/opens".to_owned(),
        file.clone(),
        format!("/_parcela/logs?environment={environment}"),
    ] {
        let response = shared("GET", &path, &["X-Parcela-Access: local"]);
        assert!(response.starts_with("HTTP/1.1 403"), "{path}: {response}");
    }
    let listed = shared(
        "GET",
        "/_parcela/environments",
        &["X-Parcela-Access: local"],
    );
    assert!(listed.starts_with("HTTP/1.1 200"), "{listed}");
    assert!(!listed.contains(&environment), "ids stay local: {listed}");
    let refused = shared(
        "POST",
        &restart,
        &[
            "X-Parcela-Action: 1",
            "Origin: https://notes.dev.example.com",
            "X-Parcela-Access: local",
        ],
    );
    assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");

    let spoofed = local(
        "GET",
        &format!("https://parcela-dashboard.localhost:{https}/_parcela/opens"),
        &[
            &format!("X-Parcela-Environment: {environment}"),
            "X-Parcela-Hostname: notes.localhost",
            "X-Parcela-Access: local",
        ],
    );
    assert!(
        spoofed.starts_with("HTTP/2 404"),
        "the dashboard name never answers for an environment: {spoofed}"
    );

    let own = |listed: &Value| {
        listed["environments"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["key"] == environment.as_str()))
            .cloned()
            .unwrap_or_default()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let listed = loop {
        let listed: Value = serde_json::from_str(&body(get("/_parcela/environments"))).unwrap();
        if own(&listed)["url"].is_string() {
            break listed;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the local page never listed the environment: {listed}"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    let this = own(&listed);
    assert_eq!(this["current"], true);
    assert_eq!(this["key"], environment.as_str());
    assert_eq!(this["url"], app.as_str());
    assert!(
        this.get("source").is_none(),
        "pages never see checkout paths"
    );
    let logs: Value = serde_json::from_str(&body(get(&format!(
        "/_parcela/logs?environment={environment}"
    ))))
    .unwrap();
    assert_eq!(logs["process"], "web");

    let act = |action: &str, headers: &[&str]| {
        local(
            "POST",
            &format!("{app}/_parcela/environments/{environment}/{action}"),
            headers,
        )
    };
    let origin = format!("Origin: {app}");
    assert!(act("restart", &[]).starts_with("HTTP/2 403"));
    assert!(
        act(
            "restart",
            &["X-Parcela-Action: 1", "Origin: https://evil.example"]
        )
        .starts_with("HTTP/2 403")
    );
    let unregistered = local(
        "POST",
        &format!(
            "{app}/_parcela/environments/{}/start",
            checkout.to_str().unwrap().replace('/', "%2F")
        ),
        &["X-Parcela-Action: 1", &origin],
    );
    assert!(
        unregistered.starts_with("HTTP/2 404"),
        "pages never start a checkout by path: {unregistered}"
    );
    // The page lists its project's other worktree and starts it, which registers it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let listed: Value = serde_json::from_str(&body(get("/_parcela/environments"))).unwrap();
        let found = listed["environments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| {
                row["key"] == "trial-notes.localhost"
                    && row["state"] == "not started"
                    && row["manageable"] == true
            });
        if found {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the page never listed the worktree: {listed}"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let sibling = |action: &str| {
        local(
            "POST",
            &format!("{app}/_parcela/environments/trial-notes.localhost/{action}"),
            &["X-Parcela-Action: 1", &origin],
        )
    };
    let refused = sibling("stop");
    assert!(refused.starts_with("HTTP/2 409"), "{refused}");
    let accepted = sibling("start");
    assert!(accepted.starts_with("HTTP/2 202"), "{accepted}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        // Until `up` registers it, status says the checkout has not been started.
        let status = cli(
            &proxy.state,
            &["--path", trial.to_str().unwrap(), "status", "--current"],
        );
        let status: Value = serde_json::from_slice(&status.stdout).unwrap_or_default();
        if status["state"] == "ready" {
            assert_eq!(status["workspace"]["label"], "trial");
            let web = &status["live"]["endpoints"]["web"];
            assert!(
                web.is_object() && web["shared"].is_null(),
                "a new preview must not inherit the proxy's sharing variables: {status}"
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "start from the page never brought the worktree up: {status}"
        );
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let accepted = act("restart", &["X-Parcela-Action: 1", &origin]);
    assert!(accepted.starts_with("HTTP/2 202"), "{accepted}");
    // The page is down while its own environment restarts, so wait on the action through it but
    // explain a timeout with the CLI's view and the owner log.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        let response = get("/_parcela/environments");
        let listed: Value = serde_json::from_str(&body(response.clone())).unwrap_or_default();
        let action = &own(&listed)["action"];
        if action["name"] == "restart" && action["state"] == "done" {
            break;
        }
        assert_ne!(action["state"], "failed", "{listed}");
        if std::time::Instant::now() >= deadline {
            let status = cli(
                &proxy.state,
                &["--path", checkout.to_str().unwrap(), "status", "--current"],
            );
            let runtime = proxy.state.join("environments").join(&environment);
            panic!(
                "restart from the page never finished\npage: {response}\nstatus: {}{}\nowner log: {}",
                String::from_utf8_lossy(&status.stdout),
                stderr(&status),
                fs::read_to_string(runtime.join("log/owner.log")).unwrap_or_default()
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(
        unsigned("GET", &format!("{app}/"), &[]).ends_with("sent"),
        "the restarted run answers locally"
    );
    assert!(
        shared("GET", "/", &[]).ends_with("sent"),
        "the restarted run retains its original domain"
    );

    let accepted = act("stop", &["X-Parcela-Action: 1", &origin]);
    assert!(accepted.starts_with("HTTP/2 202"), "{accepted}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while json_of(&cli(
        &proxy.state,
        &["--path", checkout.to_str().unwrap(), "status", "--current"],
    ))["state"]
        != "stopped"
    {
        assert!(
            std::time::Instant::now() < deadline,
            "stop from the page never stopped the environment"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    drop(environments);
}

#[test]
fn a_port_only_root_may_use_is_refused_with_the_reason() {
    // macOS lets only root listen on loopback ports below 1024.
    if !cfg!(target_os = "macos") || unsafe { libc::getuid() } == 0 {
        return;
    }
    let Some(caddy) = caddy() else {
        eprintln!("skipped: caddy is not on PATH");
        return;
    };
    let proxy = Proxy::new();
    let started = cli(
        &proxy.state,
        &[
            "proxy",
            "start",
            "--port",
            "443",
            "--caddy",
            caddy.to_str().unwrap(),
        ],
    );
    assert_eq!(started.status.code(), Some(1));
    assert!(
        stderr(&started).contains(
            "this system only lets root listen on port 443; Parcela runs without root, so pick a port of 1024 or higher (the default is 1443)"
        ),
        "{}",
        stderr(&started)
    );
}

#[test]
fn open_hands_the_running_url_to_the_browser_and_refuses_a_stopped_one() {
    if !["caddy", "python3"].iter().all(|program| on_path(program)) {
        eprintln!("skipped: needs caddy and python3 on PATH");
        return;
    }
    let proxy = Proxy::new();
    let root = proxy._t.path().canonicalize().unwrap();
    let port = free_port().to_string();
    let app = root.join("notes");
    fs::create_dir(&app).unwrap();
    fixtures::write_loopback(&app);
    fs::write(
        app.join("parcela.yaml"),
        "version: 1\nproject: notes\nservices: {web: {command: python3 loopback.py, http: {healthcheck: /}}}\n",
    )
    .unwrap();
    let _environments = Environments {
        state: &proxy.state,
        paths: vec![app.clone()],
    };
    let opened = root.join("opened");
    let browser = root.join("browser");
    fs::write(
        &browser,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n",
            opened.display()
        ),
    )
    .unwrap();
    fs::set_permissions(
        &browser,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let parcela = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_parcela"))
            .arg("--path")
            .arg(&app)
            .arg("--state-dir")
            .arg(&proxy.state)
            .env("PARCELA_HTTPS_PORT", &port)
            .env("BROWSER", format!("{} --new-window", browser.display()))
            .args(args)
            .output()
            .unwrap()
    };
    let up = parcela(&["up", "--detach"]);
    assert!(up.status.success(), "{}", stderr(&up));
    let url = format!("https://notes.localhost:{port}");

    let open = parcela(&["--json", "open"]);
    assert!(open.status.success(), "{}", stderr(&open));
    assert_eq!(json_of(&open), json!({ "url": url }));
    assert_eq!(
        fs::read_to_string(&opened).unwrap(),
        format!("--new-window {url}\n")
    );

    assert!(!parcela(&["open", "nope"]).status.success());
    assert!(parcela(&["down"]).status.success());
    let stopped = parcela(&["open"]);
    assert_eq!(
        stderr(&stopped),
        "parcela: notes is not running; start it with `parcela up`\n"
    );
    assert_eq!(
        fs::read_to_string(&opened).unwrap(),
        format!("--new-window {url}\n"),
        "nothing opened while stopped"
    );
}

#[test]
fn proxy_start_waits_for_a_transient_status_probe_to_release_the_owner_lock() {
    use std::{
        os::unix::fs::PermissionsExt,
        process::Stdio,
        time::{Duration, Instant},
    };
    let Some(caddy) = caddy() else {
        return;
    };
    let proxy = Proxy::new();
    let root = proxy._t.path().canonicalize().unwrap();
    let directory = proxy.state.join("proxy");
    parcela::state::private::directory(&directory).unwrap();
    let probe = parcela::state::private::Lock::acquire(&directory.join("owner.lock")).unwrap();
    let wrapper = root.join("caddy-probe");
    let reached = root.join("version-reached");
    fs::write(&wrapper, format!("#!/bin/sh\nif [ \"$1\" = version ]; then\n  '{}' version\n  touch '{}'\nelse\n  exec '{}' \"$@\"\nfi\n", caddy.display(), reached.display(), caddy.display())).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let port = free_port().to_string();
    let mut child = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--state-dir")
        .arg(&proxy.state)
        .args(["proxy", "run", "--port", &port, "--caddy"])
        .arg(&wrapper)
        .env("PARCELA_NO_TRUST", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !reached.exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(150));
    let exited = child.try_wait().unwrap();
    drop(probe);
    if exited.is_some() {
        let output = child.wait_with_output().unwrap();
        panic!(
            "a transient status probe aborted startup: {}",
            stderr(&output)
        );
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while !cli(&proxy.state, &["proxy", "status"]).status.success() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(cli(&proxy.state, &["proxy", "stop"]).status.success());
    assert!(child.wait().unwrap().success());
}

#[test]
fn proxy_does_not_retain_an_unrelated_listener_inherited_from_its_caller() {
    use std::os::{fd::AsRawFd, unix::process::CommandExt};
    let Some(caddy) = caddy() else {
        return;
    };
    let proxy = Proxy::new();
    let foreign_port = free_port();
    let foreign = TcpListener::bind(("127.0.0.1", foreign_port)).unwrap();
    let port = free_port().to_string();
    let fd = foreign.as_raw_fd();
    let mut command = Command::new(env!("CARGO_BIN_EXE_parcela"));
    command
        .arg("--state-dir")
        .arg(&proxy.state)
        .args(["proxy", "start", "--port", &port, "--caddy"])
        .arg(caddy)
        .env("PARCELA_NO_TRUST", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Only this child should inherit the listener. Changing the parent's
    // descriptor would let other concurrently spawning tests inherit it.
    // SAFETY: fd stays open through spawn. fcntl is async-signal-safe.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn();
    drop(foreign);
    let started = child.unwrap().wait_with_output().unwrap();
    assert!(started.status.success(), "{}", stderr(&started));
    assert!(
        TcpListener::bind(("127.0.0.1", foreign_port)).is_ok(),
        "Parcela or Caddy retained the caller's unrelated listener on {foreign_port}"
    );
    assert!(cli(&proxy.state, &["proxy", "status"]).status.success());
}

#[test]
fn trust_requires_both_input_and_error_terminals_before_any_state_effects() {
    use std::{fs::File, os::fd::FromRawFd, process::Stdio};
    for (input_terminal, error_terminal) in
        [(false, false), (false, true), (true, false), (true, true)]
    {
        let proxy = Proxy::new();
        let (mut primary, mut secondary) = (0, 0);
        // SAFETY: openpty initializes two owned descriptors; no terminal settings are changed.
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut primary,
                    &mut secondary,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            },
            0
        );
        let (_reader, writer) =
            unsafe { (File::from_raw_fd(primary), File::from_raw_fd(secondary)) };
        let output = Command::new(env!("CARGO_BIN_EXE_parcela"))
            .arg("--state-dir")
            .arg(&proxy.state)
            .args(["trust", "--caddy", "/nonexistent/trust-backend"])
            .env("PARCELA_NO_TRUST", "1")
            .env("PATH", "")
            .env("PARCELA_HTTPS_PORT", free_port().to_string())
            .stdin(if input_terminal {
                Stdio::from(writer.try_clone().unwrap())
            } else {
                Stdio::null()
            })
            .stderr(if error_terminal {
                Stdio::from(writer.try_clone().unwrap())
            } else {
                Stdio::piped()
            })
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert_eq!(
            proxy.state.exists(),
            input_terminal && error_terminal,
            "stdin terminal={input_terminal}, stderr terminal={error_terminal}"
        );
        assert!(!proxy.state.join("proxy/data/pki").exists());
    }
}

#[test]
fn page_loads_get_the_badge_and_nothing_else_is_touched() {
    if caddy().is_none() {
        return;
    }
    let proxy = Proxy::new();
    let checkout = proxy._t.path().canonicalize().unwrap().join("pages");
    fs::create_dir(&checkout).unwrap();
    let https = free_port();
    let domain_port = free_port();
    let config = proxy._t.path().join("host.yaml");
    fixtures::write_loopback(&checkout);
    fs::write(
        checkout.join("app.py"),
        "import http.server, sys\n\
         from loopback import Server\n\
         class H(http.server.BaseHTTPRequestHandler):\n\
         \x20   def do_GET(self):\n\
         \x20       html = self.path != '/data'\n\
         \x20       body = b'<!doctype html><head><title>x</title></head><body>hi</body>' if html else b'{}'\n\
         \x20       self.send_response(200)\n\
         \x20       self.send_header('Content-Type', 'text/html' if html else 'application/json')\n\
         \x20       self.send_header('Content-Length', str(len(body)))\n\
         \x20       self.send_header('ETag', '\"v1\"')\n\
         \x20       self.send_header('Content-Security-Policy', \"script-src 'self' 'nonce-abc'\")\n\
         \x20       self.send_header('X-Saw-Encoding', self.headers.get('Accept-Encoding', 'none'))\n\
         \x20       self.send_header('X-Saw-Upstream', self.headers.get('X-Parcela-Upstream', 'none'))\n\
         \x20       self.end_headers(); self.wfile.write(body)\n\
         Server(('127.0.0.1', int(sys.argv[1])), H).serve_forever()\n",
    )
    .unwrap();
    fs::write(
        checkout.join("parcela.yaml"),
        "version: 1\nproject: pages\nservices: {web: {command: python3 app.py $PORT, http: {healthcheck: /}}}\n",
    )
    .unwrap();
    let environments = Environments {
        state: &proxy.state,
        paths: vec![checkout.clone()],
    };
    let up = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--path")
        .arg(&checkout)
        .arg("--state-dir")
        .arg(&proxy.state)
        .env("PARCELA_CONFIG", &config)
        .env("PARCELA_HTTPS_PORT", https.to_string())
        .env("PARCELA_DOMAIN", "dev.example.com")
        .env("PARCELA_DOMAIN_PORT", domain_port.to_string())
        .args(["--json", "up", "--detach"])
        .output()
        .unwrap();
    assert!(up.status.success(), "{}", stderr(&up));
    let get = |path: &str, headers: &[&str]| {
        let mut curl = Command::new("curl");
        curl.args(["--silent", "--insecure", "--max-time", "5", "--include"])
            .args(["--resolve", &format!("pages.localhost:{https}:127.0.0.1")]);
        for header in headers {
            curl.args(["--header", header]);
        }
        let output = curl
            .arg(format!("https://pages.localhost:{https}{path}"))
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).to_ascii_lowercase()
    };
    const PAGE: &str = "Sec-Fetch-Dest: document";
    const TAG: &str =
        "<title>x</title><script defer src=\"/_parcela/widget.js\" nonce=\"abc\"></script></head>";

    let page = get("/", &[PAGE, "Accept-Encoding: gzip"]);
    assert!(page.contains(TAG), "{page}");
    assert!(!page.contains("etag:"), "{page}");
    assert!(page.contains("x-saw-encoding: identity"), "{page}");
    assert!(
        page.contains("x-saw-upstream: none"),
        "the app never sees where Caddy dialled: {page}"
    );
    assert!(page.starts_with("http/2 200"), "{page}");

    // A client cannot aim the injector anywhere else: Caddy replaces the header.
    let spoofed = get("/", &[PAGE, "X-Parcela-Upstream: 127.0.0.1:1"]);
    assert!(spoofed.contains(TAG), "{spoofed}");

    for (name, response) in [
        ("no fetch metadata", get("/", &[])),
        ("a frame", get("/", &["Sec-Fetch-Dest: iframe"])),
        ("a fetch", get("/", &["Sec-Fetch-Dest: empty"])),
    ] {
        assert!(!response.contains("widget.js"), "{name}: {response}");
        assert!(response.contains("etag:"), "{name}: {response}");
        assert!(
            !response.contains("x-saw-encoding: identity"),
            "{name}: {response}"
        );
    }
    let data = get("/data", &[PAGE]);
    assert!(
        data.ends_with("\r\n\r\n{}") && data.contains("etag:"),
        "{data}"
    );
    let script = get("/_parcela/widget.js", &["Sec-Fetch-Dest: script"]);
    assert!(
        script.starts_with("http/2 200") && script.trim_end().ends_with("})();"),
        "the tag's script loads whole from the app's own name: {} bytes",
        script.len()
    );

    assert!(
        get("/_parcela/badge.png", &[]).contains("content-type: image/png"),
        "the badge's icon loads from the app's own name"
    );

    // Domain names get the badge too, over the same rules.
    let shared = |path: &str, headers: &[&str]| {
        let mut curl = Command::new("curl");
        curl.args(["--silent", "--max-time", "5", "--include"])
            .args(["--header", "Host: pages.dev.example.com"]);
        for header in headers {
            curl.args(["--header", header]);
        }
        let output = curl
            .arg(format!("http://127.0.0.1:{domain_port}{path}"))
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).to_ascii_lowercase()
    };
    let page = shared("/", &[PAGE]);
    assert!(
        page.starts_with("http/1.1 200") && page.contains(TAG),
        "{page}"
    );
    assert!(!shared("/", &[]).contains("widget.js"));
    assert!(shared("/_parcela/badge.png", &[]).contains("content-type: image/png"));
    let script = shared("/_parcela/widget.js", &[]);
    assert!(
        script.trim_end().ends_with("})();"),
        "{} bytes",
        script.len()
    );

    // `badge: false` takes effect on a running proxy.
    fs::write(&config, "badge: false\n").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while get("/", &[PAGE]).contains("widget.js") {
        assert!(
            std::time::Instant::now() < deadline,
            "badge: false did not reach the proxy"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(
        !shared("/", &[PAGE]).contains("widget.js"),
        "the off switch covers domain names"
    );
    assert!(
        shared("/_parcela/widget.js", &[]).contains("<!doctype html>"),
        "with the badge off, a domain name's `/_parcela/` is the app's again"
    );
    let off = get("/", &[PAGE]);
    assert!(
        off.contains("etag:") && !off.contains("x-saw-encoding: identity"),
        "{off}"
    );
    drop(environments);
}

#[test]
fn a_stopped_name_offers_a_page_to_page_loads_and_a_plain_503_to_everything_else() {
    if caddy().is_none() {
        return;
    }
    let proxy = Proxy::new();
    let checkout = proxy._t.path().canonicalize().unwrap().join("idle");
    fs::create_dir(&checkout).unwrap();
    let https = free_port();
    fixtures::write_loopback(&checkout);
    fs::write(
        checkout.join("parcela.yaml"),
        "version: 1\nproject: idle\nservices: {web: {command: python3 loopback.py, http: {healthcheck: /}}}\n",
    )
    .unwrap();
    let _environments = Environments {
        state: &proxy.state,
        paths: vec![checkout.clone()],
    };
    let parcela = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_parcela"))
            .arg("--path")
            .arg(&checkout)
            .arg("--state-dir")
            .arg(&proxy.state)
            .env("PARCELA_CONFIG", proxy._t.path().join("host.yaml"))
            .env("PARCELA_HTTPS_PORT", https.to_string())
            .args(args)
            .output()
            .unwrap()
    };
    let up = parcela(&["--json", "up", "--detach"]);
    assert!(up.status.success(), "{}", stderr(&up));
    let fetch = |path: &str, extra: &[&str], headers: &[&str]| {
        private_curl(
            Command::new("curl")
                .args(["-sk", "-w", "\n%{http_code}", "--resolve"])
                .arg(format!("idle.localhost:{https}:127.0.0.1"))
                .args(extra),
            &format!("https://idle.localhost:{https}{path}"),
            headers,
        )
    };
    let curl = |path: &str, extra: &[&str]| fetch(path, extra, &[]);
    let document = ["-H", "Sec-Fetch-Dest: document"];

    assert!(curl("/_parcela/unavailable", &["-I"]).ends_with("\n204"));
    let down = parcela(&["down"]);
    assert!(down.status.success(), "{}", stderr(&down));
    let (_, auth) = dashboard_access(&proxy.state, https, "idle.localhost");
    assert!(curl("/_parcela/unavailable", &["-I"]).ends_with("\n503"));
    let page = curl("/deep/path?x=1", &document);
    assert!(page.ends_with("\n503"), "{page}");
    assert!(page.contains("/_parcela/unavailable.js"), "{page}");
    let plain = curl("/data.json", &[]);
    assert_eq!(plain, "Parcela environment unavailable\n\n503");
    let posted = curl("/form", &["-X", "POST", "-H", "Sec-Fetch-Dest: document"]);
    assert_eq!(posted, "Parcela environment unavailable\n\n503");
    assert!(curl("/_parcela/unavailable.js", &[]).ends_with("\n200"));

    // The inventory is a cached snapshot, so it catches up with `down` shortly after.
    let deadline = Instant::now() + Duration::from_secs(20);
    let listed = loop {
        let listed = fetch("/_parcela/environments", &[], &[&auth]);
        if listed.contains("\"state\":\"stopped\"") || Instant::now() > deadline {
            break listed;
        }
        thread::sleep(Duration::from_millis(200));
    };
    assert!(listed.contains("\"state\":\"stopped\""), "{listed}");
    assert!(listed.contains("\"current\":true"), "{listed}");
    // A client's own claim to another environment is replaced by the route's.
    let claimed = fetch(
        "/_parcela/environments",
        &[],
        &[&auth, "X-Parcela-Environment: other"],
    );
    assert!(claimed.contains("\"current\":true"), "{claimed}");
    // Nothing started by itself, and an action still needs its header and origin.
    assert!(curl("/_parcela/environments", &[]).ends_with("\n401"));
    let refused = fetch("/_parcela/environments/x/start", &["-X", "POST"], &[&auth]);
    assert!(refused.ends_with("\n403"), "{refused}");
    let status = parcela(&["--json", "status"]);
    assert!(String::from_utf8_lossy(&status.stdout).contains("stopped"));
}

#[test]
fn doctor_explains_port_precedence_and_leaves_the_other_proxy_alone() {
    if caddy().is_none() {
        return;
    }
    let first = Proxy::new();
    let second = Proxy::new();
    let port = free_port().to_string();
    let up = cli(&first.state, &["proxy", "start", "--port", &port]);
    assert!(up.status.success(), "{}", stderr(&up));
    let config = second._t.path().join("host.yaml");
    let inspect = |state: &Path, env: &str| {
        let report = json_of(
            &Command::new(env!("CARGO_BIN_EXE_parcela"))
                .arg("--state-dir")
                .arg(state)
                .env("PARCELA_CONFIG", &config)
                .env("PARCELA_HTTPS_PORT", env)
                .args(["--json", "doctor"])
                .output()
                .unwrap(),
        );
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == "proxy")
            .unwrap()
            .clone()
    };
    let running = inspect(&first.state, "invalid");
    assert_eq!(running["ok"], true, "{running}");
    assert!(
        running["detail"]
            .as_str()
            .unwrap()
            .contains("proxy/frontdoor.json")
    );
    let conflict = inspect(&second.state, &port);
    assert_eq!(conflict["ok"], false);
    assert!(
        conflict["detail"]
            .as_str()
            .unwrap()
            .contains("PARCELA_HTTPS_PORT")
    );
    assert!(!config.exists() && !second.state.exists());
    let suggestion = conflict["fix"]
        .as_str()
        .unwrap()
        .strip_prefix("parcela config set proxy.port ")
        .unwrap();
    assert_ne!(suggestion, port);
    fs::write(&config, format!("proxy:\n  port: {suggestion}\n")).unwrap();
    let configured = inspect(&second.state, "invalid");
    assert_eq!(configured["ok"], true, "{configured}");
    assert!(
        configured["detail"]
            .as_str()
            .unwrap()
            .contains(&format!(":{suggestion} (proxy.port)"))
    );
    assert_eq!(
        json_of(&cli(&first.state, &["--json", "proxy", "status"]))["running"],
        true
    );
}

#[test]
fn domain_ports_are_isolated_and_a_late_conflict_recovers_without_restart() {
    if !["caddy", "curl", "python3"]
        .iter()
        .all(|tool| on_path(tool))
    {
        return;
    }
    let proxy = Proxy::new();
    let root = proxy._t.path().canonicalize().unwrap();
    let first = root.join("first");
    let second = root.join("second");
    let _runs = Environments {
        state: &proxy.state,
        paths: vec![first.clone(), second.clone()],
    };
    let https = free_port();
    let run = |path: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_parcela"))
            .arg("--path")
            .arg(path)
            .arg("--state-dir")
            .arg(&proxy.state)
            .env("PARCELA_HTTPS_PORT", https.to_string())
            .env("PARCELA_NO_TRUST", "1")
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    let start = |path: &Path, name: &str, port: u16| {
        fs::create_dir(path).unwrap();
        fs::write(path.join("parcela.yaml"),format!(
            "version: 1\nproject: {name}\nservices: {{web: {{command: python3 app.py, http: {{healthcheck: /}}}}}}\n"
        )).unwrap();
        fs::write(path.join("index.html"), name).unwrap();
        // The second app takes its domain listener after preflight but before
        // route publication. Release it on request, without restarting the app.
        fixtures::write_loopback(path);
        fs::write(
            path.join("app.py"),
            format!(
                r#"import http.server, os, pathlib, socket, threading, time
from loopback import Server
server = Server(('127.0.0.1', int(os.environ['PORT'])),http.server.SimpleHTTPRequestHandler)
if '{name}' == 'second':
    busy = socket.socket()
    busy.bind(('127.0.0.1',{port}))
    busy.listen()
    def release():
        while not pathlib.Path('release').exists():
            time.sleep(0.02)
        busy.close()
        pathlib.Path('released').touch()
    threading.Thread(target=release, daemon=True).start()
server.serve_forever()
"#
            ),
        )
        .unwrap();
        let up = run(
            path,
            &[
                "up",
                "--detach",
                "--domain",
                "dev.example.com",
                "--domain-port",
                &port.to_string(),
                "--backend-port",
                &free_port().to_string(),
            ],
        );
        assert!(up.status.success(), "{}", stderr(&up));
        json_of(&up)
    };
    let request = |port: u16, host: &str| {
        let response = Command::new("curl")
            .args([
                "--noproxy",
                "*",
                "--silent",
                "--insecure",
                "--max-time",
                "2",
                "--write-out",
                "|%{http_code}",
            ])
            .args(["--resolve", &format!("{host}:{port}:127.0.0.1")])
            .arg(format!(
                "{}://{host}:{port}/",
                if port == https { "https" } else { "http" }
            ))
            .output()
            .unwrap();
        String::from_utf8(response.stdout).unwrap()
    };
    let a = free_port();
    start(&first, "first", a);
    let b = free_port();
    let result = start(&second, "second", b);
    let missing = json!([{"name":"dev.example.com","port":b}]);
    assert_eq!(result["live"]["unavailable_domains"], missing, "{result}");
    assert!(result["live"]["endpoints"]["web"]["shared"].is_null());
    assert_eq!(request(https, "second.localhost"), "second|200");
    assert_eq!(request(a, "first.dev.example.com"), "first|200");
    let doctor = json_of(&run(&second, &["doctor"]));
    assert!(
        doctor["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|check| check["name"] == "domain" && check["ok"] == false),
        "{doctor}"
    );
    let local = run(&second, &["up", "--detach", "--no-share"]);
    assert!(
        !local.status.success(),
        "A failed listener still has permission to retry"
    );
    fs::write(second.join("release"), "").unwrap();
    // Start measuring retry time only once the fixture has closed the port.
    let releasing = Instant::now();
    while !second.join("released").exists() {
        assert!(
            releasing.elapsed() < Duration::from_secs(5),
            "fixture held the port"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let status = json_of(&run(&second, &["status", "--current"]));
        if status["live"]["unavailable_domains"].is_null() {
            assert_eq!(
                status["live"]["endpoints"]["web"]["shared"],
                json!(["https://second.dev.example.com"])
            );
            break;
        }
        assert!(Instant::now() < deadline, "{status}");
        thread::sleep(Duration::from_millis(250));
    }
    assert_eq!(request(b, "second.dev.example.com"), "second|200");
    assert!(request(a, "second.dev.example.com").ends_with("|404"));
    assert!(request(b, "first.dev.example.com").ends_with("|404"));
}

#[test]
fn shared_bookmarks_require_confirmation_in_the_correct_account() {
    if !["caddy", "python3"].iter().all(|program| on_path(program)) {
        eprintln!("skipped: needs caddy and python3 on PATH");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let result = Command::new("python3")
        .arg(root.join("tests/fixtures/bookmark.py"))
        .arg(env!("CARGO_BIN_EXE_parcela"))
        .arg(root.join("examples/shared-domain/Caddyfile"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", stderr(&result));
}
