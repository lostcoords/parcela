#[cfg(all(target_os = "linux", feature = "tailnet-fixture"))]
mod late;

use crate::{
    environment::{
        native,
        supervisor::{Child, Node, Supervisor},
    },
    machine::checkout::Workspace,
    project::config::Manifest,
    state::workspace::{Endpoint, Role},
};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
use std::net::UdpSocket as Lease;
#[cfg(target_os = "linux")]
use std::os::{linux::net::SocketAddrExt, unix::net::UnixDatagram as Lease};

const APP: &str = r#"
version: 1
project: shop
ports: [cache]
hooks:
  setup:
    command: 'echo setup > "$PARCELA_DATA_DIR/setup"'
services:
  web:
    command: 'exec "$TEST_SERVER" --exact environment::native::tests::supervisor_revalidates_the_ready_socket --nocapture'
    http: {healthcheck: /health/status?pass=1}
    env: {PARC_TEST_SUPERVISOR_ROLE: web}
  worker:
    command: 'exec "$TEST_SERVER" --exact environment::native::tests::supervisor_revalidates_the_ready_socket --nocapture'
    healthcheck: 'test -e "$PARCELA_DATA_DIR/worker"'
    env: {PARC_TEST_SUPERVISOR_ROLE: worker}
"#;

struct Fixture {
    workspace: Workspace,
    runtime: PathBuf,
    endpoints: Vec<Endpoint>,
    ports: BTreeMap<String, u16>,
    manifest: Manifest,
    _leases: Vec<Lease>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new(yaml: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("checkout");
        fs::create_dir(&source).unwrap();
        let id = uuid::Uuid::new_v4();
        let runtime = dir.path().join(id.to_string());
        let workspace = Workspace::fixture(id, source, "shop", Role::Preview, "signup", 8).unwrap();
        let mut manifest = Manifest::parse(yaml).unwrap();
        manifest.environment.insert(
            "TEST_SERVER".into(),
            std::env::current_exe().unwrap().to_str().unwrap().into(),
        );
        // Keep these out of the ephemeral range used by concurrent tests.
        // Lease across processes, then probe with bind only. A TCP listener
        // can survive close until another test's fork finishes exec.
        let count = manifest.services.len() + manifest.ports.len();
        let offset = (uuid::Uuid::new_v4().as_u128() % 1_500) as u16;
        let (reserved, leases): (Vec<_>, Vec<_>) = (0..1_500)
            .map(|i| 27_500 + (offset + i) % 1_500)
            .filter_map(|port| {
                #[cfg(target_os = "linux")]
                let lease = {
                    let name = format!("parcela-graph-test-{port}");
                    let address = std::os::unix::net::SocketAddr::from_abstract_name(name).unwrap();
                    Lease::bind_addr(&address)
                };
                #[cfg(target_os = "macos")]
                let lease = Lease::bind(("127.0.0.1", port));
                match lease {
                    Ok(lease) => {
                        crate::state::ports::available_for_project(port).then_some((port, lease))
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => None,
                    Err(e) => panic!("cannot reserve fixture port: {e}"),
                }
            })
            .take(count)
            .unzip();
        assert_eq!(reserved.len(), count, "not enough free fixture ports");
        let mut leased = reserved.into_iter();
        let endpoints = manifest
            .services
            .keys()
            .map(|name| {
                let hostname = format!("{name}-shop-x4t2u7p5rb.localhost");
                Endpoint {
                    service: name.clone(),
                    public_url: format!("https://{hostname}:34567"),
                    hostname,
                    backend_port: leased.next().unwrap(),
                }
            })
            .collect();
        let ports = manifest.ports.iter().cloned().zip(leased).collect();
        Self {
            workspace,
            runtime,
            endpoints,
            ports,
            manifest,
            _leases: leases,
            _dir: dir,
        }
    }

    fn plan(&self) -> anyhow::Result<Vec<Node>> {
        native::plan(
            &self.manifest,
            &self.workspace,
            &self.runtime,
            &self.endpoints,
            &self.ports,
            &native::Inputs::default(),
            true,
        )
    }

    fn start(&self) -> Supervisor {
        Supervisor::new(self.plan().unwrap(), &self.runtime).unwrap()
    }

    fn file(&self, name: &str) -> PathBuf {
        self.runtime.join("data").join(name)
    }
}

fn until(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for fixture");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn shutdown(supervisor: &mut Supervisor) {
    supervisor.stop();
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        supervisor.finished().is_some()
    });
    assert_eq!(supervisor.stop_failure(), None);
}

#[test]
fn a_final_hook_gets_only_the_reviewed_workspace_and_account_environment() -> anyhow::Result<()> {
    let mut f =
        Fixture::new(&APP.replace("hooks:", "hooks:\n  teardown: {command: 'echo reviewed'}"));
    let mut inputs = native::Inputs::default();
    inputs
        .environment
        .insert("OWNER_OPTION".into(), Some("one".into()));
    f.workspace.checkout.data_home = Some(f.runtime.parent().unwrap().join("owner"));
    let nodes = native::teardown(&f.manifest, &f.workspace, &f.runtime, &inputs)?;
    assert_eq!(nodes.len(), 1);
    let node = &nodes[0];
    assert_eq!(node.name, "teardown");
    assert_eq!(node.kind, crate::environment::supervisor::Kind::Hook);
    assert!(node.stop.is_none() && node.probe.is_none() && node.depends_on.is_empty());
    assert_eq!(node.env["OWNER_OPTION"], "one");
    assert_eq!(node.env["LANG"], "C.UTF-8");
    assert!(
        node.env["PARCELA_DATA_DIR"]
            .ends_with(&format!("/workspaces/{}/data", f.workspace.checkout.id))
    );
    for key in [
        "PORT",
        "PARCELA_URL",
        "PARCELA_HOSTNAME",
        "PARCELA_PORT_CACHE",
        "PARCELA_CANDIDATE_HOSTS",
        "PARCELA_SERVICE_WEB_PORT",
    ] {
        assert!(!node.env.contains_key(key));
    }
    assert!(!f.runtime.exists());
    inputs
        .candidates
        .insert("web".into(), vec!["https://unused.invalid".into()]);
    assert!(native::teardown(&f.manifest, &f.workspace, &f.runtime, &inputs).is_err());
    inputs.candidates.clear();
    f.manifest.hooks.teardown = None;
    assert!(native::teardown(&f.manifest, &f.workspace, &f.runtime, &inputs).is_err());
    Ok(())
}

#[test]
fn home_data_is_separate_from_the_runtime_for_hooks_and_services() -> anyhow::Result<()> {
    let mut fixture = Fixture::new(
        r#"
version: 1
project: shop
env: {STORE: '${PARCELA_DATA_DIR}'}
hooks:
  setup: {command: 'echo "$HOME" > "$STORE/setup"'}
services:
  jobs:
    command: 'echo "$PARCELA_RUNTIME_DIR" > "$PARCELA_DATA_DIR/jobs" && exec /bin/sleep 20'
    healthcheck: 'test -s "$STORE/jobs"'
    stop: 'echo "$PARCELA_DATA_DIR" > "$STORE/stop"'
"#,
    );
    let home = fixture._dir.path().join("owner");
    let data = home
        .join(".local/share/parcela/workspaces")
        .join(fixture.workspace.checkout.id.to_string())
        .join("data");
    fixture.workspace.checkout.data_home = Some(home);
    let nodes = fixture.plan()?;
    assert!(!data.exists() && !fixture.runtime.exists());
    crate::state::private::directory(&data)?;
    let mut supervisor = Supervisor::new(nodes, &fixture.runtime)?;
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        assert_eq!(supervisor.failure(true), None);
        supervisor.waiting().is_empty()
    });
    shutdown(&mut supervisor);
    for (file, expected) in [
        ("setup", fixture.runtime.join("home")),
        ("jobs", fixture.runtime.clone()),
        ("stop", data.clone()),
    ] {
        assert_eq!(
            fs::read_to_string(data.join(file))?.trim(),
            expected.to_str().unwrap()
        );
    }
    assert!(fixture.runtime.join("hooks").is_dir());
    assert!(fixture.runtime.join("log").is_dir());
    assert!(!fixture.runtime.join("data").exists());
    Ok(())
}

#[test]
fn project_path_extends_the_terminal_default_and_owner_overrides_both() -> anyhow::Result<()> {
    let fixture = Fixture::new(&format!(
        "{APP}env: {{LANG: C, PATH: '/project/bin:${{PATH}}'}}\n"
    ));
    for private in [false, true] {
        let mut inputs = native::Inputs {
            tool_path: Some("/tools/bin:/usr/bin".into()),
            ..Default::default()
        };
        if private {
            inputs
                .environment
                .insert("PATH".into(), Some("/owner/bin".into()));
            inputs.environment.insert("LANG".into(), None);
        }
        let nodes = native::plan(
            &fixture.manifest,
            &fixture.workspace,
            &fixture.runtime,
            &fixture.endpoints,
            &fixture.ports,
            &inputs,
            true,
        )?;
        assert_eq!(nodes.len(), 3);
        for node in nodes {
            assert_eq!(
                node.env.get("LANG").map(String::as_str),
                (!private).then_some("C")
            );
            assert_eq!(
                node.env["PATH"],
                if private {
                    "/owner/bin"
                } else {
                    "/project/bin:/tools/bin:/usr/bin"
                }
            );
        }
    }
    Ok(())
}

#[test]
fn private_inputs_override_each_command_and_debug_excludes_values() {
    let fixture = Fixture::new(&format!(
        "{APP}env: {{SAMPLE: project, SKIP: project, COPY: '${{SAMPLE}}'}}\n"
    ));
    let inputs = native::Inputs {
        environment: BTreeMap::from([
            ("SAMPLE".into(), Some("private-${PORT}".into())),
            ("SKIP".into(), None),
            ("PARC_TEST_SUPERVISOR_ROLE".into(), None),
        ]),
        ..Default::default()
    };
    let nodes = native::plan(
        &fixture.manifest,
        &fixture.workspace,
        &fixture.runtime,
        &fixture.endpoints,
        &fixture.ports,
        &inputs,
        true,
    )
    .unwrap();
    assert_eq!(nodes.len(), 3);
    for node in nodes {
        assert_eq!(node.env["SAMPLE"], "private-${PORT}");
        assert_eq!(node.env["COPY"], "private-${PORT}");
        assert!(!node.env.contains_key("SKIP"));
        assert!(!node.env.contains_key("PARC_TEST_SUPERVISOR_ROLE"));
        assert!(!format!("{node:?}").contains("private-"));
    }
}

#[test]
fn independent_service_assignments_and_explicit_origins() {
    let fixture = Fixture::new(
        r#"
version: 1
project: shop
ports: [db-test]
env: {BASE: '${PARCELA_URL}'}
services:
  web:
    command: "true"
    http: {healthcheck: /}
  api:
    command: "true"
    http: {subdomain: api, healthcheck: /}
    env: {SELF: '${PARCELA_HOSTNAME}:${PORT}'}
  jobs: {command: "true"}
"#,
    );
    let candidates = BTreeMap::from([(
        "api".into(),
        vec![
            "https://api-a.dev.example".into(),
            "https://api-a.local:1443".into(),
        ],
    )]);
    let plan = native::plan(
        &fixture.manifest,
        &fixture.workspace,
        &fixture.runtime,
        &fixture.endpoints,
        &fixture.ports,
        &native::Inputs {
            candidates: candidates.clone(),
            ..Default::default()
        },
        true,
    )
    .unwrap();
    let env = |name: &str| &plan.iter().find(|node| node.name == name).unwrap().env;
    for endpoint in &fixture.endpoints {
        let service = env(&endpoint.service);
        assert_eq!(service["BASE"], endpoint.public_url);
        assert_eq!(service["PARCELA_GENERATION"], "8");
        assert_eq!(
            service["PARCELA_ENVIRONMENT_ID"],
            fixture.workspace.checkout.id.to_string()
        );
        assert_eq!(service["PARCELA_ENVIRONMENT_NAME"], "signup");
        assert_eq!(service["PARCELA_ROLE"], "preview");
        assert_eq!(service["PARCELA_PROJECT_ID"], "shop");
        assert_eq!(service["PARCELA_HOSTNAME"], endpoint.hostname);
        assert_eq!(service["PORT"], endpoint.backend_port.to_string());
        assert_eq!(
            service["PARCELA_PORT_DB_TEST"],
            fixture.ports["db-test"].to_string()
        );
        let prefix = format!("PARCELA_SERVICE_{}", endpoint.service.to_uppercase());
        assert_eq!(env("jobs")[&format!("{prefix}_URL")], endpoint.public_url);
        assert_eq!(
            env("jobs")[&format!("{prefix}_HOSTNAME")],
            endpoint.hostname
        );
        assert_eq!(
            env("jobs")[&format!("{prefix}_PORT")],
            endpoint.backend_port.to_string()
        );
        assert!(!service.contains_key("PARCELA_SHARE_HOSTS"));
    }
    assert_eq!(
        env("api")["SELF"],
        format!("{}:{}", env("api")["PARCELA_HOSTNAME"], env("api")["PORT"])
    );
    assert_eq!(
        env("api")["PARCELA_CANDIDATE_ORIGINS"],
        candidates["api"].join(",")
    );
    assert_eq!(
        env("api")["PARCELA_CANDIDATE_HOSTS"],
        "api-a.dev.example,api-a.local"
    );
    assert!(env("web")["PARCELA_CANDIDATE_HOSTS"].is_empty());
    let api = format!(
        "{},api-a.dev.example,api-a.local",
        env("api")["PARCELA_HOSTNAME"]
    );
    for key in ["PARCELA_HOSTS", "RAILS_DEVELOPMENT_HOSTS"] {
        assert_eq!(env("api")[key], api);
        assert_eq!(env("web")[key], env("web")["PARCELA_HOSTNAME"]);
        assert!(!env("jobs").contains_key(key));
    }
    assert_eq!(env("jobs")["PARCELA_URL"], env("web")["PARCELA_URL"]);
    assert!(!env("jobs").contains_key("PORT"));
    let other = Fixture::new(APP);
    let other_plan = other.plan().unwrap();
    assert_eq!(
        fixture.workspace.checkout.label,
        other.workspace.checkout.label
    );
    for key in [
        "PARCELA_ENVIRONMENT_ID",
        "PARCELA_DATA_DIR",
        "COMPOSE_PROJECT_NAME",
    ] {
        assert_ne!(env("web")[key], other_plan[0].env[key]);
    }
    assert!(!fixture.runtime.exists(), "planning mutated the runtime");
}

#[test]
fn invalid_reservations_and_unsupported_features_fail_during_planning() {
    let mut fixture = Fixture::new(APP);
    let web = fixture.endpoints[0].backend_port;
    for origin in [
        "http://api-a.local",
        "https://*.dev.example",
        "https://a.dev.example/path",
        "https://a.dev.example:0",
        "https://user@a.dev.example",
        "https://stale.localhost",
    ] {
        assert!(
            native::plan(
                &fixture.manifest,
                &fixture.workspace,
                &fixture.runtime,
                &fixture.endpoints,
                &fixture.ports,
                &native::Inputs {
                    candidates: BTreeMap::from([("web".into(), vec![origin.into()])]),
                    ..Default::default()
                },
                true
            )
            .is_err()
        );
    }
    fixture.ports.insert("cache".into(), web);
    assert!(fixture.plan().is_err());
    fixture.ports.clear();
    assert!(fixture.plan().is_err());
    let mut fixture = Fixture::new(APP);
    fixture.manifest.services.get_mut("web").unwrap().wildcard = true;
    assert!(fixture.plan().unwrap_err().to_string().contains("wildcard"));
    assert!(Manifest::parse(&format!("{APP}sharing: {{lan: true}}\n")).is_err());
    let compose = Manifest::parse(
        "version: 1\nproject: shop\nservices:\n  db:\n    compose: {file: compose.yaml, services: [db]}\n",
    );
    assert!(compose.unwrap_err().to_string().contains("Compose"));
    let mut fixture = Fixture::new(APP);
    fixture
        .manifest
        .processes
        .get_mut("web")
        .unwrap()
        .working_dir = Some("../unapproved".into());
    assert!(fixture.plan().is_err());
    fixture.endpoints.clear();
    assert!(fixture.plan().is_err());
}

#[test]
fn reject_existing_listeners_before_any_hook_or_service() {
    for named in [true, false] {
        // Retain the original socket. After a fork, rebinding a recently
        // closed descriptor can race the other process's exec.
        let foreign = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = foreign.local_addr().unwrap().port();
        let mut fixture = Fixture::new(APP);
        if named {
            fixture.ports.insert("cache".into(), port);
        } else {
            fixture.endpoints[0].backend_port = port;
        }
        let mut supervisor = fixture.start();
        let err = supervisor.tick(|_| Ok(())).unwrap_err();
        assert!(err.to_string().contains(&port.to_string()), "{err}");
        assert!(supervisor.children().is_empty());
        shutdown(&mut supervisor);
        assert!(!fixture.file("setup").exists());
        let _client = TcpStream::connect(foreign.local_addr().unwrap()).unwrap();
        foreign.accept().unwrap();
    }
}

fn child_server(role: &str) {
    let env = |name| std::env::var(name).unwrap();
    let path = PathBuf::from(env("PARCELA_DATA_DIR"));
    #[cfg(target_os = "linux")]
    if role == "unsafe-web" || role == "unsafe-worker" {
        require_private_network(&env("FIXTURE_HOST_NETNS"));
        let port = if role == "unsafe-worker" {
            let port = env("PARCELA_PORT_CACHE");
            let first = TcpListener::bind(format!("[::1]:{port}")).unwrap();
            fs::write(path.join("worker"), b"bound").unwrap();
            until(|| path.join("expose").exists());
            let second = TcpListener::bind(format!("0.0.0.0:{port}")).unwrap();
            fs::write(path.join("exposed"), b"yes").unwrap();
            // Keep both descriptors live through the next supervisor tick.
            until(|| path.join("finished").exists());
            drop((first, second));
            return;
        } else {
            env("PORT")
        };
        let _wildcard = TcpListener::bind(format!("0.0.0.0:{port}")).unwrap();
        fs::write(path.join("exposed"), b"yes").unwrap();
        until(|| path.join("finished").exists());
        return;
    }
    #[cfg(target_os = "macos")]
    if role == "inherited" {
        // The listening socket is still held on stderr. Keep the process
        // alive without serving a single client under the new image.
        // The observer treats existence as the completed exec notification.
        // Publish the PID atomically so it never sees an empty new file.
        crate::state::private::write_bytes(
            &path.join("executed"),
            std::process::id().to_string().as_bytes(),
        )
        .unwrap();
        until(|| path.join("finished").exists());
        return;
    }
    if role == "worker" {
        let _cache = TcpListener::bind(format!("127.0.0.1:{}", env("PARCELA_PORT_CACHE"))).unwrap();
        fs::write(path.join("worker"), b"bound").unwrap();
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    if role == "delayed-web" {
        until(|| path.join("response").exists());
    }
    let address = format!("127.0.0.1:{}", env("PORT"));
    let mut listener = TcpListener::bind(&address).unwrap();
    listener.set_nonblocking(true).unwrap();
    loop {
        if path.join("close-http").exists() {
            drop(listener);
            fs::write(path.join("closed-http"), "").unwrap();
            until(|| path.join("finish-http").exists());
            return;
        }
        if path.join("crash").exists() {
            fs::remove_file(path.join("crash")).unwrap();
            std::process::exit(17);
        }
        #[cfg(target_os = "macos")]
        if path.join("exec").exists() {
            use std::os::fd::OwnedFd;
            fs::write(path.join("original"), std::process::id().to_string()).unwrap();
            let error = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "environment::native::tests::supervisor_revalidates_the_ready_socket",
                    "--nocapture",
                ])
                .env("PARC_TEST_SUPERVISOR_ROLE", "inherited")
                .stderr(OwnedFd::from(listener))
                .exec();
            panic!("exec: {error}");
        }
        if path.join("rebind").exists() {
            fs::remove_file(path.join("rebind")).unwrap();
            drop(listener);
            listener = TcpListener::bind(&address).unwrap();
            listener.set_nonblocking(true).unwrap();
            fs::write(path.join("rebound"), b"ok").unwrap();
        }
        let (mut stream, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            Err(err) => panic!("{err}"),
        };
        // On Darwin accept inherits the listener's nonblocking mode.
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let headers = BufReader::new(&stream)
            .lines()
            .map(Result::unwrap)
            .take_while(|line| !line.is_empty())
            .collect::<Vec<_>>();
        assert_eq!(headers[0], "GET /health/status?pass=1 HTTP/1.1");
        assert!(headers.contains(&format!("Host: {}:34567", env("PARCELA_HOSTNAME"))));
        assert!(headers.contains(&"X-Forwarded-Proto: https".to_owned()));
        if role == "delayed-web" {
            stream
                .write_all(&fs::read(path.join("response")).unwrap())
                .unwrap();
            continue;
        }
        let code = if path.join("allow").exists() {
            204
        } else {
            503
        };
        write!(
            stream,
            "HTTP/1.1 {code} Test\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        fs::write(path.join("probed"), code.to_string()).unwrap();
    }
}

#[test]
fn supervisor_revalidates_the_ready_socket() {
    if let Ok(role) = std::env::var("PARC_TEST_SUPERVISOR_ROLE") {
        child_server(&role);
        return;
    }
    let fixture = Fixture::new(APP);
    let mut plan = fixture.plan().unwrap();
    // Restart permission cannot authorize a same-process socket swap.
    plan.iter_mut()
        .find(|node| node.name == "web")
        .unwrap()
        .max_restarts = 1;
    let mut supervisor = Supervisor::new(plan, &fixture.runtime).unwrap();
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        fixture.file("probed").exists() && fixture.file("worker").exists()
    });
    let listeners = |children: &BTreeMap<String, Child>| {
        native::listeners(children, &fixture.endpoints, &fixture.ports)
    };
    assert!(listeners(&supervisor.children()).unwrap().is_empty());
    assert!(
        supervisor
            .waiting()
            .contains(&"web: readiness check returned HTTP 503 (expected 2xx)".into())
    );
    fs::write(fixture.file("allow"), b"ok").unwrap();
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        supervisor.waiting().is_empty()
    });
    let saved = serde_json::to_vec(&supervisor.children()).unwrap();
    let children = serde_json::from_slice(&saved).unwrap();
    let proofs = listeners(&children).unwrap();
    assert!(proofs["web"].same_binding(&listeners(&children).unwrap()["web"]));
    assert_eq!(proofs.len(), 1);
    for name in ["worker", "web"] {
        let mut unregistered = children.clone();
        unregistered.get_mut(name).unwrap().native.command = None;
        assert!(listeners(&unregistered).is_err());
    }
    fs::write(fixture.file("rebind"), b"ok").unwrap();
    until(|| fixture.file("rebound").exists());
    assert!(
        listeners(&children)
            .unwrap_err()
            .to_string()
            .contains("since readiness")
    );
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        assert!(supervisor.children()["web"].listener.is_none());
        supervisor.failure(false).is_some()
    });
    assert!(children["worker"].identity.as_ref().unwrap().alive());
    shutdown(&mut supervisor);
    assert_eq!(
        fs::read_to_string(fixture.file("setup")).unwrap(),
        "setup\n"
    );
}

#[test]
fn native_readiness_reports_only_the_current_probe_and_clears_on_success() {
    let fixture = Fixture::new(&APP.replace("ROLE: web", "ROLE: delayed-web"));
    let port = fixture.endpoints[0].backend_port;
    let mut nodes = fixture.plan().unwrap();
    let worker = nodes.iter_mut().find(|node| node.name == "worker").unwrap();
    worker.probe = Some(super::Probe::Exec(
        r#"test -f "$PARCELA_DATA_DIR/permit" || exit 23"#.into(),
    ));
    let mut supervisor = Supervisor::new(nodes, &fixture.runtime).unwrap();
    let no_listener = format!("web: no loopback listener on port {port}");
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        let waiting = supervisor.waiting();
        waiting.contains(&no_listener)
            && waiting.contains(&"worker: readiness check exited with code 23".into())
    });
    fs::write(fixture.file("permit"), "").unwrap();
    for (response, expected) in [
        (
            "PRIVATE invalid status\r\n",
            "web: readiness check received no valid HTTP status",
        ),
        (
            "HTTP/1.1 403 PRIVATE\r\nSet-Cookie: PRIVATE\r\n\r\nPRIVATE",
            "web: readiness check returned HTTP 403 (expected 2xx)",
        ),
    ] {
        fs::write(fixture.file("response"), response).unwrap();
        until(|| {
            supervisor.tick(|_| Ok(())).unwrap();
            supervisor.waiting() == [expected]
        });
        assert!(supervisor.children()["web"].listener.is_none());
        assert!(
            native::listeners(&supervisor.children(), &fixture.endpoints, &fixture.ports)
                .unwrap()
                .is_empty()
        );
    }
    fs::write(fixture.file("response"), "HTTP/1.1 200 OK\r\n\r\n").unwrap();
    fs::write(fixture.file("rebind"), "swap").unwrap();
    until(|| fixture.file("rebound").exists());
    supervisor.tick(|_| Ok(())).unwrap();
    assert!(!supervisor.waiting().iter().any(|row| row.contains("403")));
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        supervisor.waiting().is_empty()
    });
    assert!(supervisor.children()["web"].listener.is_some());
    shutdown(&mut supervisor);
}

#[test]
fn closing_http_withdraws_immediately_and_never_waits_on_an_exited_service() {
    for next in ["exit", "replacement", "timeout"] {
        let fixture = Fixture::new(APP);
        let mut graph = fixture.start();
        fs::write(fixture.file("allow"), "").unwrap();
        until(|| {
            graph.tick(|_| Ok(())).unwrap();
            graph.waiting().is_empty()
        });
        let worker = graph.children()["worker"].identity.clone().unwrap();
        fs::write(fixture.file("close-http"), "").unwrap();
        until(|| fixture.file("closed-http").exists());
        assert!(graph.tick(|_| Ok(())).unwrap());
        let saved = graph.children();
        assert!(saved["web"].listener.is_none());
        assert!(
            native::listeners(&saved, &fixture.endpoints, &fixture.ports)
                .unwrap()
                .is_empty()
        );

        if next == "timeout" {
            until(|| {
                graph.tick(|_| Ok(())).unwrap();
                assert!(graph.children()["web"].listener.is_none());
                graph.failure(false).is_some()
            });
            assert!(worker.alive());
            let log = crate::environment::logs::directory(&fixture.runtime);
            assert!(
                crate::environment::logs::tail(&log, "web", 8)
                    .unwrap()
                    .iter()
                    .any(|line| line.contains("lost its ready listener"))
            );
            shutdown(&mut graph);
            continue;
        }
        if next == "replacement" {
            let stranger =
                TcpListener::bind(("127.0.0.1", fixture.endpoints[0].backend_port)).unwrap();
            let mut recovered =
                Supervisor::adopt(fixture.plan().unwrap(), &fixture.runtime, &saved);
            recovered.tick(|_| Ok(())).unwrap();
            assert!(recovered.children()["web"].listener.is_none());
            // Only the successor signals. The original fixture still
            // owns the child handle and can reap the terminal status.
            until(|| !saved["web"].identity.as_ref().unwrap().alive());
            until(|| {
                graph.tick(|_| Ok(())).unwrap();
                graph.failure(false).is_some()
            });
            graph.tick(|_| Ok(())).unwrap();
            assert!(worker.alive());
            shutdown(&mut graph);
            let _client = TcpStream::connect(stranger.local_addr().unwrap()).unwrap();
            stranger.accept().unwrap();
            continue;
        }
        fs::write(fixture.file("finish-http"), "").unwrap();
        until(|| {
            graph.tick(|_| Ok(())).unwrap();
            graph.children()["web"].exit.is_some()
        });
        assert!(worker.alive());
        assert_eq!(graph.children()["web"].exit, Some(0));
        assert!(graph.waiting().is_empty());
        let message = "web exited with code 0 and stopped serving HTTP";
        assert_eq!(graph.failure(false).as_deref(), Some(message));
        let status = graph.list();
        let web = status["services"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "web")
            .unwrap();
        assert_eq!(web["status"], "exited");
        assert_eq!(web["exit_issue"], "http_stopped");
        assert_eq!(web["exit_code"], 0);
        let recovered =
            Supervisor::adopt(fixture.plan().unwrap(), &fixture.runtime, &graph.children());
        assert_eq!(recovered.failure(false).as_deref(), Some(message));
        shutdown(&mut graph);
    }
}

#[test]
fn restart_publishes_only_after_fresh_readiness() {
    let fixture = Fixture::new(APP);
    let mut nodes = fixture.plan().unwrap();
    nodes
        .iter_mut()
        .find(|node| node.name == "web")
        .unwrap()
        .max_restarts = 1;
    let mut supervisor = Supervisor::new(nodes, &fixture.runtime).unwrap();
    fs::write(fixture.file("allow"), b"ok").unwrap();
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        supervisor.waiting().is_empty()
    });
    let previous = supervisor.children();
    let original = native::listeners(&previous, &fixture.endpoints, &fixture.ports).unwrap();
    fs::write(fixture.file("crash"), b"ok").unwrap();
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        supervisor.children()["web"].restarts == 1
    });
    assert!(supervisor.children()["web"].listener.is_none());
    assert!(
        native::listeners(&supervisor.children(), &fixture.endpoints, &fixture.ports)
            .unwrap()
            .is_empty()
    );
    assert!(original["web"].revalidate().is_err());
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        supervisor.waiting().is_empty()
    });
    let current = supervisor.children();
    let replacement = native::listeners(&current, &fixture.endpoints, &fixture.ports).unwrap();
    assert_ne!(replacement, original);
    assert_eq!(current["worker"].identity, previous["worker"].identity);
    assert_ne!(current["web"].identity, previous["web"].identity);
    shutdown(&mut supervisor);
}

#[test]
fn launch_scrubs_inherited_descriptors_and_environment_for_every_command() {
    use std::os::fd::AsRawFd;
    if std::env::var_os("PARCELA_PARENT_MARKER").is_none() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("not-for-services");
        let file = fs::File::create(&marker).unwrap();
        let fd = file.as_raw_fd();
        fs::write(dir.path().join("bash"), "#!/bin/sh\nexit 99\n").unwrap();
        fs::set_permissions(dir.path().join("bash"), fs::Permissions::from_mode(0o700)).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .env_clear()
            .env("PARCELA_PARENT_MARKER", "1")
            .env("PATH", dir.path())
            .env("HOME", dir.path())
            .env("GITHUB_TOKEN", "fixture")
            .env("SSH_AUTH_SOCK", &marker)
            .env("DOCKER_CONTEXT", "fixture")
            .env("PARCELA_CONFIG", &marker)
            .env("PARCELA_LAN", "1")
            .arg("--exact")
            .arg("environment::native::tests::launch_scrubs_inherited_descriptors_and_environment_for_every_command")
            .arg("--nocapture");
        // SAFETY: the test passes one owned marker descriptor through exec.
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(fd, 191) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        assert!(command.status().unwrap().success());
        return;
    }
    assert!(std::path::Path::new("/dev/fd/191").exists());
    let fixture = Fixture::new(
        r#"
version: 1
project: shop
env:
  PATH: '${PARCELA_PRIMARY_DIR}/bin:${PATH}'
hooks:
  setup: {command: "check setup"}
  prestart: {command: "check prestart"}
services:
  jobs:
    command: 'check service && exec /bin/sleep 20'
    healthcheck: 'test -f "$PARCELA_DATA_DIR/service" && check probe'
    stop: 'check stop'
"#,
    );
    let bin = fixture.workspace.checkout.source.join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(
        bin.join("check"),
        r#"#!/bin/sh
set -eu
test -z "${PARCELA_PARENT_MARKER-}${SSH_AUTH_SOCK-}${GITHUB_TOKEN-}${DOCKER_CONTEXT-}"
test -z "${PARCELA_CONFIG-}${PARCELA_LAN-}${PARCELA_URL-}${PORT-}${BROWSER-}"
test "$LANG" = "C.UTF-8"
test "$HOME" = "$PARCELA_RUNTIME_DIR/home"
test "$TMPDIR" = "$PARCELA_RUNTIME_DIR/tmp"
test ! -e /dev/fd/191
test "$PATH" = "$PARCELA_PRIMARY_DIR/bin:/usr/local/bin:/usr/bin:/bin"
echo "$1" >> "$PARCELA_DATA_DIR/order"
echo ok > "$PARCELA_DATA_DIR/$1"
"#,
    )
    .unwrap();
    fs::set_permissions(bin.join("check"), fs::Permissions::from_mode(0o700)).unwrap();
    let mut supervisor = fixture.start();
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        assert_eq!(supervisor.failure(true), None);
        supervisor.waiting().is_empty()
    });
    shutdown(&mut supervisor);
    assert_eq!(
        fs::read_to_string(fixture.file("order")).unwrap(),
        "setup\nprestart\nservice\nprobe\nstop\n"
    );
}

#[test]
fn a_replaced_directory_cannot_redirect_project_commands() {
    let fixture = Fixture::new(
        r#"
version: 1
project: shop
services:
  jobs:
    command: 'echo unsafe > marker'
    working_dir: service
"#,
    );
    let inside = fixture.workspace.checkout.source.join("service");
    let other = fixture._dir.path().join("other");
    fs::create_dir(&inside).unwrap();
    fs::create_dir(&other).unwrap();
    let mut supervisor = fixture.start();
    fs::rename(&inside, fixture.workspace.checkout.source.join("old")).unwrap();
    std::os::unix::fs::symlink(&other, inside).unwrap();
    let err = supervisor.tick(|_| Ok(())).unwrap_err();
    assert!(err.to_string().contains("working directory"), "{err}");
    assert!(supervisor.children().is_empty());
    assert!(!other.join("marker").exists());
}

#[test]
fn refuse_mixed_graphs_and_wrong_or_unprotected_data_roots() {
    let mut a = Fixture::new(APP);
    let b = Fixture::new(APP);
    let mut nodes = a.plan().unwrap();
    nodes.push(b.plan().unwrap().remove(0));
    assert!(Supervisor::new(nodes, &a.runtime).is_err());
    assert!(Supervisor::new(a.plan().unwrap(), &b.runtime).is_err());
    assert!(!b.runtime.exists());
    fs::create_dir(&a.runtime).unwrap();
    fs::set_permissions(&a.runtime, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Supervisor::new(a.plan().unwrap(), &a.runtime).is_err());
    a.runtime = b.runtime;
    assert!(a.plan().is_err());
}

#[cfg(target_os = "linux")]
fn require_private_network(host: &str) {
    let interfaces = fs::read_to_string("/proc/net/dev").unwrap();
    let names: Vec<_> = interfaces
        .lines()
        .skip(2)
        .map(|s| s.split_once(':').unwrap().0.trim())
        .collect();
    assert_eq!(names, ["lo"]);
    assert_ne!(
        fs::read_link("/proc/self/ns/net")
            .unwrap()
            .to_str()
            .unwrap(),
        host
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "wildcard tests require scripts/check-native-listener namespaces"]
fn reject_wildcards_at_readiness_and_after_publication() {
    let host = std::env::var("PARCELA_HOST_NETNS").unwrap();
    require_private_network(&host);
    for service in ["web", "worker"] {
        let mut fixture = Fixture::new(APP);
        let config = fixture.manifest.processes.get_mut(service).unwrap();
        config.env.insert(
            "PARC_TEST_SUPERVISOR_ROLE".into(),
            format!("unsafe-{service}"),
        );
        config.env.insert("FIXTURE_HOST_NETNS".into(), host.clone());
        let mut supervisor = fixture.start();
        fs::write(fixture.file("allow"), b"ok").unwrap();
        if service == "worker" {
            until(|| {
                supervisor.tick(|_| Ok(())).unwrap();
                supervisor.waiting().is_empty()
            });
            fs::write(fixture.file("expose"), b"now").unwrap();
            until(|| fixture.file("exposed").exists());
            assert!(
                native::listeners(&supervisor.children(), &fixture.endpoints, &fixture.ports)
                    .is_err()
            );
        }
        until(|| match supervisor.tick(|_| Ok(())) {
            Ok(_) => false,
            Err(error) => {
                let message = format!("{error:#}");
                assert!(message.contains("unsafe listener at 0.0.0.0"), "{message}");
                assert!(message.contains(if service == "worker" {
                    "named port cache"
                } else {
                    "service web"
                }));
                true
            }
        });
        shutdown(&mut supervisor);
        for port in [fixture.ports["cache"], fixture.endpoints[0].backend_port] {
            TcpListener::bind(("127.0.0.1", port)).unwrap();
        }
    }
}

#[test]
fn new_run_clears_only_its_own_pending_hook_markers() {
    let fixture = Fixture::new(APP);
    drop(fixture.start());
    let setup = fixture.runtime.join("hooks/setup.exit");
    let other = fixture.runtime.join("hooks/prestart.exit");
    fs::write(&setup, b"0").unwrap();
    fs::set_permissions(&setup, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&other, b"0").unwrap();
    drop(Supervisor::adopt(
        fixture.plan().unwrap(),
        &fixture.runtime,
        &BTreeMap::new(),
    ));
    assert!(setup.exists());
    drop(fixture.start());
    assert!(!setup.exists());
    assert!(other.exists());
    std::os::unix::fs::symlink(&other, &setup).unwrap();
    assert!(Supervisor::new(fixture.plan().unwrap(), &fixture.runtime).is_err());
    assert!(setup.is_symlink());
    assert_eq!(fs::read(other).unwrap(), b"0");
}

const RECOVERY: &str = r#"
version: 1
project: shop
hooks:
  setup: {command: 'echo setup >> "$PARCELA_DATA_DIR/setup"'}
services:
  worker:
    command: 'echo $$ > "$PARCELA_DATA_DIR/service"; exec /bin/sleep 30'
    healthcheck: |
      test -s "$PARCELA_DATA_DIR/service" || exit 1
      echo $$ > "$PARCELA_DATA_DIR/probe"
      if test -e "$PARCELA_DATA_DIR/hold-probe"; then exec /bin/sleep 30; fi
    stop: |
      echo $$ >> "$PARCELA_DATA_DIR/stop"
      while test -e "$PARCELA_DATA_DIR/hold-stop"; do /bin/sleep .01; done
"#;

#[test]
fn a_repository_replaced_during_setup_cannot_start_a_service() {
    let mut fixture = Fixture::new(
        r#"
version: 1
project: shop
hooks:
  setup:
    command: |
      touch "$PARCELA_DATA_DIR/setup"
      while ! test -f "$PARCELA_DATA_DIR/resume"; do /bin/sleep .01; done
services:
  worker:
    command: 'touch "$PARCELA_DATA_DIR/service"'
"#,
    );
    let control = fixture.workspace.checkout.source.join(".git");
    fs::create_dir(&control).unwrap();
    fixture.workspace = fixture.workspace.repin().unwrap();
    let mut supervisor = fixture.start();
    supervisor.tick(|_| Ok(())).unwrap();
    until(|| fixture.file("setup").exists());
    fs::rename(&control, control.with_file_name("old")).unwrap();
    fs::create_dir(&control).unwrap();
    assert!(
        fixture.plan().is_err(),
        "replanning accepted a new repository"
    );
    fs::write(fixture.file("resume"), "").unwrap();
    until(|| match supervisor.tick(|_| Ok(())) {
        Ok(_) => false,
        Err(error) => {
            assert!(error.to_string().contains("repository_changed"), "{error}");
            true
        }
    });
    assert!(!fixture.file("service").exists());
}

#[test]
fn every_native_command_waits_for_its_durable_record() {
    interrupted_registration(false);
}

#[test]
fn every_native_command_rechecks_the_checkout_after_registration() {
    interrupted_registration(true);
}

fn interrupted_registration(replace: bool) {
    for fail in ["setup", "service", "probe", "stop"] {
        let fixture = Fixture::new(RECOVERY);
        let mut supervisor = fixture.start();
        let mut stopping = false;
        let mut saved = Vec::new();
        until(|| {
            let result = supervisor.tick(|graph| {
                let children = graph.children();
                let (key, id) = if let Some(worker) = children.get("worker") {
                    if let Some(id) = &worker.native.probe {
                        ("probe", &id.identity)
                    } else if let Some(id) = &worker.native.stop {
                        ("stop", &id.identity)
                    } else {
                        ("service", worker.identity.as_ref().unwrap())
                    }
                } else {
                    ("setup", children["setup"].identity.as_ref().unwrap())
                };
                assert!(id.alive());
                #[cfg(target_os = "linux")]
                assert!(
                    fs::read(format!("/proc/{}/environ", id.pid))
                        .unwrap()
                        .is_empty()
                );
                saved.push(id.clone());
                if key == fail {
                    if replace {
                        // The parent still has the ability to withhold the
                        // command and inputs from the idle session leader.
                        fs::create_dir(fixture.workspace.checkout.source.join(".git"))?;
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(50));
                    assert!(!fixture.file(key).exists());
                    anyhow::bail!("simulated durable write failure");
                }
                Ok(())
            });
            if let Err(error) = result {
                let expected = if replace {
                    "repository_changed"
                } else {
                    "durable write failure"
                };
                assert!(error.to_string().contains(expected), "{error}");
                return true;
            }
            if !stopping && supervisor.waiting().is_empty() {
                supervisor.stop();
                stopping = true;
            }
            false
        });
        drop(supervisor);
        until(|| saved.iter().all(|id| !id.alive()));
        assert!(!fixture.file(fail).exists());
        assert!(!fixture.file("stop").exists());
    }
}

#[test]
fn a_denied_stop_after_registration_needs_only_one_explicit_retry() {
    let fixture = Fixture::new(
        r#"
version: 1
project: shop
services:
  worker:
    command: 'exec /bin/sleep 30'
    stop: 'echo once >> "$PARCELA_DATA_DIR/stops"'
"#,
    );
    let mut graph = fixture.start();
    until(|| {
        graph.tick(|_| Ok(())).unwrap();
        graph.waiting().is_empty()
    });
    graph.stop();
    let mut saved = BTreeMap::new();
    until(|| {
        graph
            .tick(|state| {
                saved = state.children();
                anyhow::bail!("inputs changed after registration")
            })
            .is_err()
    });
    assert!(saved["worker"].native.stop.is_some());
    drop(graph);
    native::rescue(&mut saved).unwrap();
    assert!(saved["worker"].native.stop.is_none());
    assert!(saved["worker"].native.stop_failed);
    assert!(!fixture.file("stops").exists());
    let mut retry = Supervisor::adopt(fixture.plan().unwrap(), &fixture.runtime, &saved);
    retry.retry_failed_stops();
    shutdown(&mut retry);
    assert!(retry.children()["worker"].stopped);
    assert_eq!(fs::read_to_string(fixture.file("stops")).unwrap(), "once\n");
}

#[cfg(target_os = "linux")]
#[test]
fn descendant_cleanup_includes_background_jobs_and_detached_sessions() {
    let fixture = Fixture::new(
        r#"
version: 1
project: shop
services:
  worker:
    command: |
      /bin/sleep 30 &
      echo $! > "$PARCELA_DATA_DIR/background"
      /usr/bin/setsid /bin/sh -c 'echo $$ > "$PARCELA_DATA_DIR/detached"; exec /bin/sleep 30' &
      while test ! -s "$PARCELA_DATA_DIR/detached"; do /bin/sleep .01; done
      exit 0
"#,
    );
    let mut supervisor = fixture.start();
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        supervisor.finished().is_some()
    });
    let mut children = supervisor.children();
    let worker = &children["worker"];
    assert_eq!(worker.exit, Some(0));
    assert!(worker.identity.is_none());
    assert!(worker.native.empty());
    for file in ["background", "detached"] {
        let pid = fs::read_to_string(fixture.file(file))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            crate::process::Identity::read(pid).unwrap().is_none(),
            "{file} survived"
        );
    }
    native::rescue(&mut children).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "native sessions require scripts/check-native-listener"]
fn polling_an_exiting_session_never_confuses_exit_with_an_owner_change() {
    use crate::process::{Identity, signal_session};
    use std::process::Stdio;

    require_private_network(&std::env::var("PARCELA_HOST_NETNS").unwrap());
    let dir = tempfile::tempdir().unwrap();
    // Closing stdin lets the registered leader exit while the observer
    // reads /proc. Poll before reaping so that the PID cannot be reused.
    for _ in 0..32 {
        let token = format!("parcela-command-{}", uuid::Uuid::new_v4());
        let mut command = Command::new("/bin/cat");
        command
            .arg0(&token)
            .env_clear()
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        // SAFETY: setsid changes only the new child's session and takes no pointers.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        // Match the real leader's startup handshake. Wait for cat to
        // execute before inspecting argv, then race only the exit below.
        child.stdin.as_mut().unwrap().write_all(b"R").unwrap();
        let mut ready = [0];
        std::io::Read::read_exact(child.stdout.as_mut().unwrap(), &mut ready).unwrap();
        assert_eq!(ready, *b"R");
        let identity = Identity::read(child.id()).unwrap().unwrap();
        assert!(signal_session(&identity, &token, 0).unwrap());
        drop(child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(2);
        let observed = loop {
            match signal_session(&identity, &token, 0) {
                Ok(true) if Instant::now() < deadline => continue,
                status => break status,
            }
        };
        assert!(child.wait().unwrap().success());
        assert!(!observed.unwrap());
    }
}

#[test]
fn rescue_rejects_unrelated_sessions_even_with_matching_birth_identity() {
    let fixture = Fixture::new(RECOVERY);
    let mut supervisor = fixture.start();
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        supervisor.waiting().is_empty()
    });
    let mut other = Command::new("/bin/sleep");
    other.arg("30");
    // SAFETY: setsid has no pointer arguments or process-global side effects in the parent.
    unsafe {
        other.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut stranger = other.spawn().unwrap();
    let mut forged = supervisor.children();
    forged.get_mut("worker").unwrap().identity =
        crate::process::Identity::read(stranger.id()).unwrap();
    let result = native::rescue(&mut forged);
    let status = stranger.try_wait().unwrap();
    if status.is_none() {
        stranger.kill().unwrap();
    }
    stranger.wait().unwrap();
    assert!(result.is_err());
    assert!(status.is_none());
    shutdown(&mut supervisor);
}

fn crash_owner(phase: &str) {
    let mut fixture = Fixture::new(if phase == "http" { APP } else { RECOVERY });
    (fixture.endpoints, fixture.ports) =
        serde_json::from_str(&std::env::var("FIXTURE_RESERVATIONS").unwrap()).unwrap();
    fixture.runtime = std::env::var_os("FIXTURE_RUNTIME").unwrap().into();
    fixture.workspace.checkout.source = fixture.runtime.parent().unwrap().join("checkout");
    fixture.workspace.checkout.id = fixture
        .runtime
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    fixture.workspace = fixture.workspace.repin().unwrap();
    let mut supervisor = fixture.start();
    if phase == "http" {
        fs::write(fixture.file("allow"), "yes").unwrap();
    }
    fs::write(fixture.file(&format!("hold-{phase}")), "hold").unwrap();
    let block = || {
        fs::write(fixture.file("paused"), "paused").unwrap();
        std::thread::sleep(Duration::from_secs(12));
        panic!("owner was never killed");
    };
    let save = |graph: &Supervisor| -> anyhow::Result<()> {
        let mut record = fs::File::create(fixture.file("record"))?;
        serde_json::to_writer(&mut record, &graph.children())?;
        record.sync_all()?;
        if phase == "gate" {
            block();
        }
        Ok(())
    };
    let mut stopping = false;
    until(|| {
        if supervisor.tick(save).unwrap() {
            save(&supervisor).unwrap();
        }
        if phase == "stop" && !stopping && supervisor.waiting().is_empty() {
            supervisor.stop();
            stopping = true;
        }
        match phase {
            "stop" | "probe" => fixture.file(phase).exists(),
            "service" | "http" => supervisor.waiting().is_empty(),
            _ => false,
        }
    });
    save(&supervisor).unwrap();
    block();
}

#[test]
#[ignore = "owner SIGKILL and orphan adoption require scripts/check-native-listener"]
fn recover_from_owner_death_before_authorization_and_mid_command() {
    if let Ok(phase) = std::env::var("FIXTURE_CRASH_PHASE") {
        crash_owner(&phase);
        return;
    }
    #[cfg(target_os = "linux")]
    require_private_network(&std::env::var("PARCELA_HOST_NETNS").unwrap());
    for phase in ["gate", "service", "probe", "stop", "http"] {
        let fixture = Fixture::new(if phase == "http" { APP } else { RECOVERY });
        let mut owner = Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env("TMPDIR", fixture._dir.path())
            .env("FIXTURE_RUNTIME", &fixture.runtime)
            .env("FIXTURE_RESERVATIONS", serde_json::to_string(&(&fixture.endpoints, &fixture.ports)).unwrap())
            .env("FIXTURE_CRASH_PHASE", phase)
            .args(["--exact", "environment::native::tests::recover_from_owner_death_before_authorization_and_mid_command", "--ignored", "--nocapture"])
            .spawn().unwrap();
        until(|| {
            assert!(
                owner.try_wait().unwrap().is_none(),
                "owner exited early at {phase}"
            );
            fixture.file("paused").exists()
        });
        owner.kill().unwrap();
        owner.wait().unwrap();
        let mut children: BTreeMap<String, Child> =
            serde_json::from_slice(&fs::read(fixture.file("record")).unwrap()).unwrap();
        let ids: Vec<_> = children
            .values()
            .flat_map(Child::identities)
            .cloned()
            .collect();
        match phase {
            "gate" => {
                until(|| ids.iter().all(|id| !id.alive()));
                assert!(!fixture.file("setup").exists());
            }
            "probe" => {
                assert_eq!(ids.len(), 2);
                assert!(ids.iter().all(|id| id.alive()));
                fs::rename(
                    &fixture.workspace.checkout.source,
                    fixture._dir.path().join("moved"),
                )
                .unwrap();
                fs::create_dir(&fixture.workspace.checkout.source).unwrap();
                native::rescue(&mut children).unwrap();
                assert!(!fixture.file("stop").exists());
            }
            "http" => {
                // Exercise an orphaned but healthy service and named port.
                // Always rescue the live fixtures, including on assertion failure.
                let checks = std::panic::catch_unwind(|| {
                    let restore =
                        || native::listeners(&children, &fixture.endpoints, &fixture.ports);
                    let recovered = restore().unwrap();
                    let host = format!("{}:34567", fixture.endpoints[0].hostname);
                    assert_eq!(
                        native::probe_status(&recovered["web"], &host, "/health/status?pass=1")
                            .unwrap(),
                        Some(204)
                    );
                    fs::write(fixture.file("rebind"), "swap").unwrap();
                    until(|| fixture.file("rebound").exists());
                    assert!(recovered["web"].revalidate().is_err());
                    assert!(
                        restore()
                            .unwrap_err()
                            .to_string()
                            .contains("since readiness")
                    );
                });
                native::rescue(&mut children).unwrap();
                if let Err(error) = checks {
                    std::panic::resume_unwind(error);
                }
            }
            phase => {
                let mut successor =
                    Supervisor::adopt(fixture.plan().unwrap(), &fixture.runtime, &children);
                if phase == "stop" {
                    assert_eq!(ids.len(), 2);
                    assert!(ids.iter().all(|id| id.alive()));
                    fs::remove_file(fixture.file("hold-stop")).unwrap();
                    successor.stop();
                    until(|| {
                        successor
                            .tick(|_| anyhow::bail!("duplicate stop command"))
                            .unwrap();
                        successor.finished().is_some()
                    });
                    assert!(successor.stop_failure().is_some(), "unknown stop result");
                    let saved = successor.children();
                    let mut again =
                        Supervisor::adopt(fixture.plan().unwrap(), &fixture.runtime, &saved);
                    again.stop();
                    again
                        .tick(|_| anyhow::bail!("duplicate interrupted stop"))
                        .unwrap();
                    assert!(again.finished().is_some());
                } else {
                    assert_eq!(ids.len(), 1);
                    assert!(ids.iter().all(|id| id.alive()));
                    shutdown(&mut successor);
                }
                assert_eq!(
                    fs::read_to_string(fixture.file("stop"))
                        .unwrap()
                        .lines()
                        .count(),
                    1
                );
                assert_eq!(
                    fs::read_to_string(fixture.file("setup")).unwrap(),
                    "setup\n"
                );
                assert!(
                    successor
                        .children()
                        .values()
                        .all(|c| c.identities().next().is_none())
                );
            }
        }
        assert!(ids.iter().all(|id| !id.alive()));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_drains_background_groups_and_a_detached_direct_child() {
    if let Ok(role) = std::env::var("PARC_TEST_GROUP") {
        // SAFETY: each call affects only this disposable helper.
        if role == "group" {
            assert_eq!(unsafe { libc::setpgid(0, 0) }, 0);
        } else {
            assert_eq!(role, "session");
            assert!(unsafe { libc::setsid() } > 0);
        }
        let data = PathBuf::from(std::env::var_os("PARCELA_DATA_DIR").unwrap());
        fs::write(data.join(role), std::process::id().to_string()).unwrap();
        std::thread::sleep(Duration::from_secs(12));
        return;
    }
    let fixture = Fixture::new(
        r#"
version: 1
project: shop
services:
  worker:
    command: |
      /bin/sleep 12 &
      echo $! > "$PARCELA_DATA_DIR/background"
      PARC_TEST_GROUP=group "$TEST_SERVER" --exact environment::native::tests::macos_drains_background_groups_and_a_detached_direct_child --nocapture &
      until test -s "$PARCELA_DATA_DIR/group"; do /bin/sleep .01; done
      exit 0
"#,
    );
    let mut supervisor = fixture.start();
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        supervisor.finished().is_some()
    });
    assert_eq!(supervisor.children()["worker"].exit, Some(0));
    let gone = |file: PathBuf| {
        let pid = fs::read_to_string(file).unwrap().trim().parse().unwrap();
        assert!(crate::process::Identity::read(pid).unwrap().is_none());
    };
    gone(fixture.file("background"));
    gone(fixture.file("group"));

    let fixture = Fixture::new(
        r#"
version: 1
project: shop
services:
  worker:
    command: 'exec "$TEST_SERVER" --exact environment::native::tests::macos_drains_background_groups_and_a_detached_direct_child --nocapture'
    env: {PARC_TEST_GROUP: session}
"#,
    );
    let mut supervisor = fixture.start();
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        fixture.file("session").exists()
    });
    let mut children = supervisor.children();
    let mut forged = serde_json::to_value(&children).unwrap();
    forged["worker"]["native"]["command"]["task"] = serde_json::json!([0, 0, 0, 0, 0, 0, 0, 0]);
    let mut forged = serde_json::from_value(forged).unwrap();
    assert!(native::rescue(&mut forged).is_err());
    assert!(children["worker"].identity.as_ref().unwrap().alive());
    native::rescue(&mut children).unwrap();
    gone(fixture.file("session"));
}

#[cfg(target_os = "macos")]
#[test]
fn recovery_rejects_a_different_image_in_the_actual_listener_child() {
    let fixture = Fixture::new(APP);
    let mut supervisor = fixture.start();
    fs::write(fixture.file("allow"), b"ok").unwrap();
    until(|| {
        supervisor.tick(|_| Ok(())).unwrap();
        supervisor.waiting().is_empty()
    });
    // Reopen the last report while the supervisor is not ticking. The
    // wrapper identity, launch nonce and listening socket all survive exec.
    let saved = serde_json::to_vec(&supervisor.children()).unwrap();
    let children: BTreeMap<String, Child> = serde_json::from_slice(&saved).unwrap();
    let original = native::listeners(&children, &fixture.endpoints, &fixture.ports).unwrap();
    let leader = children["web"].identity.as_ref().unwrap();
    fs::write(fixture.file("exec"), b"go").unwrap();
    until(|| fixture.file("executed").exists());
    let pid = fs::read_to_string(fixture.file("executed")).unwrap();
    assert_eq!(pid, fs::read_to_string(fixture.file("original")).unwrap());
    assert_ne!(leader.pid.to_string(), pid);
    assert!(leader.alive());
    assert!(original["web"].revalidate().is_err());
    let new = crate::process::VerifiedListener::pin(leader, original["web"].address().port())
        .unwrap()
        .unwrap();
    assert!(!original["web"].same_binding(&new));
    let err = native::listeners(&children, &fixture.endpoints, &fixture.ports).unwrap_err();
    assert!(err.to_string().contains("since readiness"), "{err}");
    supervisor.tick(|_| Ok(())).unwrap();
    assert!(supervisor.children()["web"].listener.is_none());
    assert!(children["worker"].identity.as_ref().unwrap().alive());
    shutdown(&mut supervisor);
}
