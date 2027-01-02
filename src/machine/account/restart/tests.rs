use super::*;
use crate::{
    environment::native,
    machine::{
        account::inputs::{self, Inputs},
        edge::store::Store,
        policy,
    },
};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::MetadataExt,
    path::PathBuf,
    thread,
};

const PLAN: &str = r#"
version: 1
project: demo
services:
  web:
    command: |
      echo started >> "$PARCELA_DATA_DIR/starts"
      exec "$RESTART_TEST_BINARY" --exact machine::account::restart::tests::recheck_after_withdrawal
    http: {healthcheck: /}
  worker:
    command: 'exec /bin/sleep 60'
"#;

fn until(mut check: impl FnMut() -> Result<bool>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check()? {
        ensure!(Instant::now() < deadline, "restart fixture timed out");
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

struct Fixture {
    root: PathBuf,
    machine: policy::Machine,
    launch: Launch,
    graph: Supervisor,
    report: Report,
    pending: Option<Replacement>,
    _lock: Lock,
}

impl Fixture {
    fn start(state: &Path, approved: &Value, first_port: u16, plan: &str) -> Result<Self> {
        let source = state.join("checkout");
        fs::create_dir(&source)?;
        fs::write(source.join("parcela.yaml"), plan)?;
        let mut machine = policy::tests::fixture();
        let account = &mut machine.accounts[0];
        account.fixture_state = Some(state.join("catalog"));
        private::directory(&account.state())?;
        machine.edge_uid = state.metadata()?.uid();
        machine.local.port = 34567;
        // Separate stores have no common reservation table. Give concurrent
        // supervisors disjoint ranges through every restart and rebind.
        machine.backend = policy::Backend {
            first: first_port,
            last: first_port + 249,
        };
        let store = Store::fixture(state, &machine)?;
        Self::launch(&source, approved, machine, &store, plan)
    }

    fn launch(
        source: &Path,
        approved: &Value,
        machine: policy::Machine,
        store: &Store,
        plan: &str,
    ) -> Result<Self> {
        let account = &machine.accounts[0];
        let mut catalog = Catalog::open(account, true)?;
        let checkout = catalog.register(source, None)?.checkout;
        let root = catalog::runtime(account, checkout.id);
        private::write_json(&inputs::path(&root), approved)?;
        let inputs = Inputs::resolve(&root, &checkout.source, None)?;
        let run = Uuid::new_v4();
        let (_, manifest) = checkout.confirmed(None)?;
        let launch = Launch {
            allocation: store.prepare(
                &machine,
                &machine.accounts[0],
                &checkout.plan(&manifest, run),
            )?,
            checkout,
            local_port: machine.local.port,
            lan_port: None,
            default_service: manifest.default_service.clone(),
            lan_candidate: false,
            tailnet_candidates: Default::default(),
            document: plan.into(),
            inputs: inputs.fingerprint,
            compose_digest: None,
            teardown: None,
            boot: crate::process::boot_id()?,
        };
        catalog.intent(launch.checkout.id, run)?;
        launch.save(&machine.accounts[0])?;
        catalog.activate(launch.checkout.id, run, &launch.boot, false)?;
        let nodes = native::plan(
            &manifest,
            &launch.workspace(),
            &root,
            &launch.services(),
            &launch.allocation.ports,
            &inputs.launch,
            false,
        )?;
        let lock = Lock::acquire(&root.join("owner.lock"))?;
        let mut report = Report::starting(run, &lock)?;
        let mut graph = Supervisor::new(nodes, &root)?;
        until(|| {
            graph.tick(|state| report.save(&root, Some(state)))?;
            Ok(graph.waiting().is_empty())
        })?;
        report.phase = Phase::Ready;
        report.reached_ready = true;
        report.save(&root, Some(&graph))?;
        Ok(Self {
            root,
            machine,
            launch,
            graph,
            report,
            pending: None,
            _lock: lock,
        })
    }

    fn tick(&mut self) -> Result<bool> {
        self.graph
            .tick(|state| self.report.save(&self.root, Some(state)))?;
        Replacement::tick(
            &mut self.pending,
            &self.root,
            &self.launch,
            &mut self.report,
            &mut self.graph,
            Duration::from_secs(5),
            |run| {
                let saved = Report::load(&self.root, run)?.context("missing registration")?;
                assert!(
                    saved.children["web"]
                        .identity
                        .as_ref()
                        .is_some_and(Identity::alive)
                        || saved
                            .children
                            .get("db")
                            .and_then(|db| db.identities().nth(1))
                            .is_some_and(Identity::alive)
                );
                self.launch.verify_active(&self.machine.accounts[0])?;
                self.machine.account(self.machine.accounts[0].uid)?;
                owner::permit_start(&self.root, run, false)
            },
        )
    }

    fn request(&self) -> Result<Uuid> {
        let request = Request {
            id: Uuid::new_v4(),
            owner: self.report.owner.clone(),
            run: self.report.run,
            service: "web".into(),
            issued: ipc::stamp()?,
        };
        private::write_json(&self.root.join("restart.json"), &request)?;
        Ok(request.id)
    }

    fn withdraw(&mut self) -> Result<Uuid> {
        let id = self.request()?;
        until(|| {
            self.tick()?;
            Ok(self.pending.is_none() || self.report.withdrawal.is_some())
        })?;
        assert_eq!(self.report.withdrawal, Some(id));
        assert!(outcome(&self.root, id)?.is_none());
        Ok(id)
    }

    fn acknowledge(&mut self, id: Uuid) -> Result<Result<u32, String>> {
        private::write_json(&self.root.join("withdrawn.json"), &id)?;
        until(|| {
            self.tick()?;
            Ok(self.pending.is_none())
        })?;
        assert_eq!(self.report.replacing, None);
        assert_eq!(self.report.withdrawal, None);
        Ok(outcome(&self.root, id)?
            .context("missing restart outcome")?
            .result)
    }
}

#[test]
fn recheck_after_withdrawal() -> Result<()> {
    if std::env::var_os("RESTART_TEST_BINARY").is_some() {
        let address = ("127.0.0.1", std::env::var("PORT")?.parse::<u16>()?);
        let mut listener = TcpListener::bind(address)?;
        loop {
            let (mut stream, _) = listener.accept()?;
            let mut request = BufReader::new(&stream).lines();
            let start = request.next().transpose()?.context("no request")?;
            for line in request {
                if line?.is_empty() {
                    break;
                }
            }
            if start == "GET /stream HTTP/1.1" {
                stream.write_all(b"1")?;
                stream.read_exact(&mut [0])?;
                stream.write_all(b"2")?;
                continue;
            }
            if start == "GET /rebind HTTP/1.1" {
                drop(listener);
                listener = TcpListener::bind(address)?;
            }
            if start == "GET /dependency HTTP/1.1" {
                let data = PathBuf::from(std::env::var("PARCELA_DATA_DIR")?);
                if data.join("http-unready").exists() {
                    stream.write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\n\r\n")?;
                    continue;
                }
            }
            stream.write_all(b"HTTP/1.1 204 OK\r\nConnection: close\r\n\r\n")?;
            if start == "GET /exit HTTP/1.1" {
                break;
            }
        }
        return Ok(());
    }

    let dir = tempfile::tempdir()?;
    let approved = json!({"RESTART_TEST_BINARY":std::env::current_exe()?, "APP_KEY":"original"});
    let mut f = Fixture::start(&dir.path().canonicalize()?, &approved, 29000, PLAN)?;
    let worker = f.report.children["worker"].identity.clone().unwrap();
    let starts = f.root.join("data/starts");
    let yaml = f.launch.checkout.source.join("parcela.yaml");
    assert_eq!(fs::read_to_string(&starts)?, "started\n");

    let record = f.root.join("run.json");
    let original = fs::read(&record)?;
    for reason in [
        "environment_changed",
        "plan_changed",
        "cleanup_uncertain",
        "account_disabled",
    ] {
        let id = f.withdraw()?;
        match reason {
            "environment_changed" => {
                let mut changed = approved.clone();
                changed["APP_KEY"] = json!("replacement");
                private::write_json(&inputs::path(&f.root), &changed)?;
            }
            "plan_changed" => fs::write(&yaml, PLAN.replace("echo started", "echo different"))?,
            "cleanup_uncertain" => private::write_bytes(&record, b"{}")?,
            _ => f.machine.accounts[0].enabled = false,
        }
        let error = f.acknowledge(id)?.unwrap_err();
        assert!(error.starts_with(reason), "{error}");
        assert!(f.report.children["web"].identity.is_none());
        assert_eq!(f.report.children["worker"].identity.as_ref(), Some(&worker));
        assert!(worker.alive());
        assert_eq!(fs::read_to_string(&starts)?, "started\n");

        // Restoring the approved state cannot replay the failed request.
        private::write_bytes(&record, &original)?;
        fs::write(&yaml, PLAN)?;
        private::write_json(&inputs::path(&f.root), &approved)?;
        f.machine.accounts[0].enabled = true;
        assert!(!f.tick()?);
    }
    let id = f.withdraw()?;
    let pid = f.acknowledge(id)?.unwrap();
    assert_eq!(pid, f.report.children["web"].identity.as_ref().unwrap().pid);
    assert_eq!(fs::read_to_string(&starts)?, "started\nstarted\n");
    assert_eq!(f.report.children["worker"].identity.as_ref(), Some(&worker));
    assert!(worker.alive());

    // A stop arriving after the owner's polling check still closes the gate.
    let id = f.withdraw()?;
    owner::stop(&f.root, f.report.run)?;
    assert_eq!(f.acknowledge(id)?.unwrap_err(), "start cancelled");
    assert_eq!(fs::read_to_string(&starts)?, "started\nstarted\n");

    f.graph.stop();
    until(|| {
        f.graph.tick(|_| Ok(()))?;
        Ok(f.graph.finished().is_some())
    })?;
    assert!(!worker.alive());
    Ok(())
}

#[test]
fn a_restart_checks_only_its_live_dependencies_before_and_after_drain() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let approved = json!({"RESTART_TEST_BINARY": std::env::current_exe()?});
    let plan = PLAN.replace("  web:\n", "  web:\n    depends_on: [db, api]\n")
        + r#"    healthcheck: 'echo checked >> "$PARCELA_DATA_DIR/unrelated"'
  db:
    command: 'exec /bin/sleep 60'
    healthcheck: |
      echo checked >> "$PARCELA_DATA_DIR/checks"
      if test -f "$PARCELA_DATA_DIR/hang"; then exec /bin/sleep 60; fi
      test ! -f "$PARCELA_DATA_DIR/db-unready"
  api:
    command: 'exec "$RESTART_TEST_BINARY" --exact machine::account::restart::tests::recheck_after_withdrawal'
    http: {subdomain: api, healthcheck: /dependency}
"#;
    let mut f = Fixture::start(&dir.path().canonicalize()?, &approved, 30000, &plan)?;
    let data = f.root.join("data");
    let web = f.report.children["web"].identity.clone().unwrap();
    let db = f.report.children["db"].identity.clone().unwrap();
    let count =
        |name: &str| -> Result<usize> { Ok(fs::read_to_string(data.join(name))?.lines().count()) };

    // Neither the owner nor the dependencies exited. Both previously
    // passed startup. A failed request must not withdraw the current URL.
    for (file, reason) in [
        ("db-unready", "dependency db failed"),
        ("http-unready", "dependency api failed"),
    ] {
        fs::write(data.join(file), "")?;
        let id = f.request()?;
        until(|| {
            f.tick()?;
            assert!(f.report.replacing.is_none());
            assert!(f.report.withdrawal.is_none());
            Ok(f.pending.is_none())
        })?;
        let error = outcome(&f.root, id)?.unwrap().result.unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert!(web.alive());
        assert!(f.report.children["web"].listener.is_some());
        assert!(db.alive());
        fs::remove_file(data.join(file))?;
    }

    // A change after successful preflight prevents the replacement
    // command even though the old process has already drained.
    let id = f.withdraw()?;
    fs::write(data.join("db-unready"), "")?;
    let error = f.acknowledge(id)?.unwrap_err();
    assert!(error.contains("dependency db failed"), "{error}");
    assert!(!web.alive());
    assert_eq!(count("starts")?, 1);
    assert_eq!(count("checks")?, 5);
    fs::remove_file(data.join("db-unready"))?;

    let id = f.withdraw()?;
    let pid = f.acknowledge(id)?.map_err(anyhow::Error::msg)?;
    assert_eq!(f.report.children["web"].identity.as_ref().unwrap().pid, pid);
    assert_eq!(count("starts")?, 2);
    assert_eq!(count("checks")?, 7);
    assert_eq!(count("unrelated")?, 1);
    assert!(db.alive());

    // Even an expired request must drain its registered helper.
    fs::write(data.join("hang"), "")?;
    let id = f.request()?;
    f.tick()?;
    let helper = f.report.children["db"].identities().nth(1).unwrap().clone();
    assert!(helper.alive());
    f.pending.as_mut().unwrap().deadline = Instant::now();
    f.tick()?;
    assert!(outcome(&f.root, id)?.unwrap().result.is_err());
    assert!(!helper.alive());
    assert_eq!(f.report.children["db"].identities().count(), 1);
    assert!(db.alive());
    f.graph.stop();
    until(|| {
        f.graph.tick(|_| Ok(()))?;
        Ok(f.graph.finished().is_some())
    })
}

#[tokio::test]
async fn readiness_needs_the_current_owner_and_a_fresh_publication() -> Result<()> {
    use tokio::time::{sleep, timeout};

    let dir = tempfile::tempdir()?;
    let approved = json!({"RESTART_TEST_BINARY": std::env::current_exe()?});
    let mut f = Fixture::start(&dir.path().canonicalize()?, &approved, 29250, PLAN)?;
    let account = f.machine.accounts[0].clone();
    let agent = Agent::new(account.clone(), f.machine.clone());
    let id = f.launch.checkout.id;
    let item = Catalog::open(&account, false)?.get(id)?;
    let other_owner = f.report.children["web"].identity.clone().unwrap();
    let refresh = |previous_owner: bool| -> Result<Uuid> {
        let mut observation = agent.observe(&item)?.context("missing observation")?;
        if previous_owner {
            observation.report.owner = other_owner.clone();
        }
        let mut routes = agent.routes.write().unwrap();
        let (runs, _) = routes.refresh(vec![observation]);
        Ok(*runs[0].bindings.values().next().unwrap())
    };
    let acknowledge = |handle| -> Result<()> {
        agent.routes.write().unwrap().applied(
            ipc::stamp()?,
            None,
            [(handle, "published".into())].into(),
            vec![],
        );
        Ok(())
    };

    acknowledge(refresh(true)?)?;
    let stale_owner = agent.view(&item).await?;
    acknowledge(refresh(false)?)?;
    assert_eq!(agent.view(&item).await?["ready"], true);

    // A live owner can resume and write to disk before the next pulse.
    // The previous edge acknowledgment is still in its longer lease.
    sleep(Duration::from_millis(1050)).await;
    f.report.save(&f.root, Some(&f.graph))?;
    let stale = agent.view(&item).await?;
    assert_eq!(stale["application_ready"], true);
    assert_eq!(stale["ready"], false);
    assert_eq!(stale["endpoints"][0]["route"], "verifying");
    assert_eq!(stale_owner["ready"], false);

    acknowledge(refresh(false)?)?;
    // A previous observation cannot satisfy a new wait. A second
    // acknowledgment with the same old owner report cannot either.
    let waiting = agent.wait(id, f.report.run);
    tokio::pin!(waiting);
    assert!(
        timeout(Duration::from_millis(60), &mut waiting)
            .await
            .is_err()
    );
    acknowledge(refresh(false)?)?;
    assert!(
        timeout(Duration::from_millis(160), &mut waiting)
            .await
            .is_err()
    );
    f.report.save(&f.root, Some(&f.graph))?;
    acknowledge(refresh(false)?)?;
    assert_eq!(
        timeout(Duration::from_secs(2), waiting).await??["ready"],
        true
    );
    // Conversely, a fresh owner with the same binding does not clear
    // a subsequent wait until the edge confirms it again.
    let second = agent.wait(id, f.report.run);
    tokio::pin!(second);
    assert!(
        timeout(Duration::from_millis(60), &mut second)
            .await
            .is_err()
    );
    f.report.save(&f.root, Some(&f.graph))?;
    let handle = refresh(false)?;
    assert_eq!(agent.view(&item).await?["ready"], true);
    assert!(
        timeout(Duration::from_millis(160), &mut second)
            .await
            .is_err()
    );
    acknowledge(handle)?;
    assert_eq!(
        timeout(Duration::from_secs(2), second).await??["ready"],
        true
    );

    f.graph.stop();
    until(|| {
        f.graph.tick(|_| Ok(()))?;
        Ok(f.graph.finished().is_some())
    })
}

fn two_servers(state: &Path, port: u16) -> Result<(Fixture, Agent)> {
    let approved = json!({"RESTART_TEST_BINARY": std::env::current_exe()?});
    let plan = format!(
        r#"{PLAN}  api:
    command: 'exec "$RESTART_TEST_BINARY" --exact machine::account::restart::tests::recheck_after_withdrawal'
    http: {{subdomain: api, healthcheck: /}}
"#
    );
    let f = Fixture::start(&state.canonicalize()?, &approved, port, &plan)?;
    let agent = Agent::new(f.machine.accounts[0].clone(), f.machine.clone());
    Ok((f, agent))
}

impl Fixture {
    fn refresh(&self, agent: &Agent) -> Result<BTreeMap<Uuid, Uuid>> {
        let item = Catalog::open(&agent.account, false)?.get(self.launch.checkout.id)?;
        let observation = agent.observe(&item)?.context("lost the entire run")?;
        let (mut runs, _) = agent.routes.write().unwrap().refresh(vec![observation]);
        Ok(runs.pop().context("no live service")?.bindings)
    }
}

#[tokio::test]
async fn an_exit_between_heartbeats_preserves_the_live_sibling() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut f, agent) = two_servers(dir.path(), 29500)?;
    let endpoints = &f.launch.allocation.endpoints;
    let web = endpoints["web"].0.binding;
    let (api, port) = &endpoints["api"];
    let before = f.refresh(&agent)?;
    ensure!(before.len() == 2 && before.contains_key(&api.binding));
    let preserved = [(web, before[&web])]
        .into_iter()
        .collect::<BTreeMap<_, _>>();

    // The owner has not ticked yet. Its last Ready report still has both stamps.
    let mut client = TcpStream::connect(("127.0.0.1", *port))?;
    client.write_all(b"GET /exit HTTP/1.1\r\nHost: localhost\r\n\r\n")?;
    until(|| Ok(!crate::process::VerifiedListener::bound(*port)?))?;
    let stale_ready = f.refresh(&agent);
    f.report.phase = Phase::Degraded;
    until(|| {
        f.graph.tick(|_| Ok(()))?;
        Ok(f.graph.failure(false).is_some())
    })?;
    f.report.save(&f.root, Some(&f.graph))?;
    let degraded = f.refresh(&agent);
    // The dashboard receives the current publication and the matching
    // process even though readiness for the whole workspace is false.
    agent.routes.write().unwrap().applied(
        ipc::stamp()?,
        None,
        [(before[&web], "published".into())].into(),
        vec![],
    );
    let item = Catalog::open(&agent.account, false)?.get(f.launch.checkout.id)?;
    let status = agent.view(&item).await;
    f.graph.stop();
    until(|| {
        f.graph.tick(|_| Ok(()))?;
        Ok(f.graph.finished().is_some())
    })?;
    assert_eq!(stale_ready?, preserved);
    assert_eq!(degraded?, preserved);
    let status = status?;
    assert_eq!(status["state"], "unavailable");
    assert_eq!(status["application_ready"], false);
    assert_eq!(status["endpoints"][0]["service"], "web");
    assert_eq!(status["endpoints"][0]["route"], "published");
    assert_eq!(status["endpoints"][1]["route"], "not_published");
    let services = status["services"].as_array().unwrap();
    let service = |name: &str| services.iter().find(|row| row["name"] == name).unwrap();
    assert_eq!(service("web")["status"], "running");
    assert_eq!(
        service("web")["pid"],
        f.report.children["web"].identity.as_ref().unwrap().pid
    );
    assert_eq!(service("api")["exit_issue"], "http_stopped");
    Ok(())
}

#[test]
fn rebind_withdraws_only_the_changed_route_until_an_explicit_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut f, agent) = two_servers(dir.path(), 29750)?;
    let endpoints = &f.launch.allocation.endpoints;
    let (web, api) = (endpoints["web"].0.binding, endpoints["api"].0.binding);
    let before = f.refresh(&agent)?;
    let worker = f.report.children["worker"].identity.clone().unwrap();
    let request = |service: &str, path: &str| -> Result<TcpStream> {
        let mut stream = TcpStream::connect(("127.0.0.1", endpoints[service].1))?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        write!(stream, "GET /{path} HTTP/1.1\r\nHost: localhost\r\n\r\n")?;
        Ok(stream)
    };
    let mut stream = request("api", "stream")?;
    let mut byte = [0];
    stream.read_exact(&mut byte)?;
    assert_eq!(byte, *b"1");
    request("web", "rebind")?.read_exact(&mut byte)?;

    // A scan may arrive before the owner notices the new socket.
    let surviving = [(api, before[&api])].into_iter().collect();
    assert_eq!(f.refresh(&agent)?, surviving);
    until(|| {
        f.graph.tick(|_| Ok(()))?;
        f.report.phase = Phase::Degraded;
        f.report.save(&f.root, Some(&f.graph))?;
        assert!(f.report.children["web"].listener.is_none());
        assert_eq!(f.refresh(&agent)?, surviving);
        Ok(f.graph.failure(false).is_some())
    })?;
    let id = f.withdraw()?;
    assert_eq!(f.refresh(&agent)?, surviving);
    f.acknowledge(id)?.map_err(anyhow::Error::msg)?;
    let after = f.refresh(&agent)?;
    assert_ne!(before[&web], after[&web]);
    assert_eq!(before[&api], after[&api]);
    assert!(worker.alive());
    stream.write_all(b"+")?;
    stream.read_exact(&mut byte)?;
    assert_eq!(byte, *b"2");
    f.graph.stop();
    until(|| {
        f.graph.tick(|_| Ok(()))?;
        Ok(f.graph.finished().is_some())
    })
}

/// Exercise the account's real catalog and publication scan separately
/// from the TLS load generator. Both projects use the same service names.
#[tokio::test]
#[ignore = "opt-in multi-project renewal benchmark, requires jj and eight test ports"]
async fn workspace_renewals() -> Result<()> {
    use crate::machine::account::{PULSE_INTERVAL, scans::Scans};
    use std::{collections::HashSet, process::Command};

    let home = tempfile::tempdir()?;
    let state = home.path().canonicalize()?;
    let mut machine = policy::tests::fixture();
    machine.edge_uid = state.metadata()?.uid();
    machine.accounts[0].fixture_state = Some(state.join("catalog"));
    private::directory(&machine.accounts[0].state())?;
    machine.backend = policy::Backend {
        first: 31000,
        last: 31249,
    };
    let store = Store::fixture(&state, &machine)?;
    let agent = std::sync::Arc::new(Agent::new(machine.accounts[0].clone(), machine.clone()));
    let approved = json!({"RESTART_TEST_BINARY": std::env::current_exe()?});
    let mut sources = Vec::new();
    for project in ["shop", "mail"] {
        let plan = format!(
            r#"version: 1
project: {project}
services:
  web:
    command: 'exec "$RESTART_TEST_BINARY" --exact machine::account::restart::tests::recheck_after_withdrawal'
    http: {{healthcheck: /}}
  api:
    command: 'exec "$RESTART_TEST_BINARY" --exact machine::account::restart::tests::recheck_after_withdrawal'
    http: {{subdomain: api, healthcheck: /}}
"#
        );
        let main = state.join(project).join("main");
        fs::create_dir_all(&main)?;
        let jj = |args: &[&str]| -> Result<()> {
            let result =
                Command::new(std::env::var_os("PARCELA_TEST_JJ").unwrap_or_else(|| "jj".into()))
                    .current_dir(&main)
                    .env_clear()
                    .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                    .env("HOME", &state)
                    .env("JJ_CONFIG", "")
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .args(args)
                    .output()?;
            ensure!(
                result.status.success(),
                "fixture setup failed: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            Ok(())
        };
        jj(&["git", "init", "--colocate"])?;
        fs::write(main.join("parcela.yaml"), &plan)?;
        jj(&["describe", "-m", "test: prepare service fixture"])?;
        jj(&["workspace", "add", "-r", "@", "../review"])?;
        sources.push((main, plan.clone()));
        sources.push((state.join(project).join("review"), plan));
    }

    let mut fixtures = Vec::new();
    let result = async {
        for (source, plan) in sources {
            fixtures.push(Fixture::launch(
                &source,
                &approved,
                machine.clone(),
                &store,
                &plan,
            )?);
        }
        let mut scans = Scans::default();
        let mut latency = Vec::new();
        let mut expected = None;
        let mut pulses = tokio::time::interval(PULSE_INTERVAL);
        pulses.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        for _ in 0..25 {
            pulses.tick().await;
            for fixture in &mut fixtures {
                fixture.graph.tick(|_| Ok(()))?;
                fixture.report.save(&fixture.root, Some(&fixture.graph))?;
            }
            let start = Instant::now();
            let (observations, unresolved) = scans.observations(&agent).await?;
            let (runs, _) = agent.routes.write().unwrap().refresh(observations);
            let elapsed = start.elapsed();
            ensure!(
                unresolved.is_empty() && runs.len() == 4,
                "renewal lost a checkout after {elapsed:?} ({} runs, {} unresolved)",
                runs.len(),
                unresolved.len()
            );
            let live: HashSet<_> = runs
                .iter()
                .flat_map(|run| run.bindings.values().copied())
                .collect();
            ensure!(
                live.len() == 8 && *expected.get_or_insert_with(|| live.clone()) == live,
                "lost or replaced a service"
            );
            let mut routes = agent.routes.write().unwrap();
            routes.applied(
                ipc::stamp()?,
                None,
                live.iter().map(|id| (*id, "published".into())).collect(),
                vec![],
            );
            for run in &runs {
                for name in ["api", "web"] {
                    let id = routes.handle(run.run, name)?;
                    ensure!(run.bindings.values().any(|v| *v == id), "wrong checkout");
                }
            }
            latency.push(elapsed);
        }
        latency.sort_unstable();
        eprintln!(
            "25 renewal scans, 4 jj workspaces, 8 HTTP services. p50 {:?}, p95 {:?}, max {:?}",
            latency[12], latency[23], latency[24]
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    agent.routes.write().unwrap().refresh(Vec::new());
    for f in &mut fixtures {
        f.graph.stop();
    }
    until(|| {
        for f in &mut fixtures {
            f.graph.tick(|_| Ok(()))?;
        }
        Ok(fixtures.iter().all(|f| f.graph.finished().is_some()))
    })?;
    result
}
