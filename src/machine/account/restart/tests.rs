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
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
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
        let mut catalog = Catalog::open(account, true)?;
        let checkout = catalog.register(&source, None)?.checkout;
        let root = catalog::runtime(account, checkout.id);
        private::write_json(&inputs::path(&root), approved)?;
        let inputs = Inputs::load(&root)?;
        let run = Uuid::new_v4();
        machine.edge_uid = state.metadata()?.uid();
        machine.local.port = 34567;
        // Separate stores have no common reservation table. Give concurrent
        // supervisors disjoint ranges through every restart and rebind.
        machine.backend = policy::Backend {
            first: first_port,
            last: first_port + 249,
        };
        let (_, manifest) = checkout.confirmed(None)?;
        let store = Store::fixture(state, &machine)?;
        let launch = Launch {
            allocation: store.prepare(
                &machine,
                &machine.accounts[0],
                &checkout.plan(&manifest, run),
            )?,
            checkout,
            local_port: machine.local.port,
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
                );
                self.launch.verify_active(&self.machine.accounts[0])?;
                self.machine.account(self.machine.accounts[0].uid)?;
                owner::permit_start(&self.root, run, false)
            },
        )
    }

    fn withdraw(&mut self) -> Result<Uuid> {
        let request = Request {
            id: Uuid::new_v4(),
            owner: self.report.owner.clone(),
            run: self.report.run,
            service: "web".into(),
            issued: ipc::stamp()?,
        };
        private::write_json(&self.root.join("restart.json"), &request)?;
        assert!(self.tick()?);
        assert_eq!(self.report.withdrawal, Some(request.id));
        assert!(outcome(&self.root, request.id)?.is_none());
        Ok(request.id)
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
        let listener = TcpListener::bind(("127.0.0.1", std::env::var("PORT")?.parse::<u16>()?))?;
        for stream in listener.incoming() {
            let mut stream = stream?;
            let mut request = BufReader::new(&stream).lines();
            let stop = request.next().transpose()?.as_deref() == Some("GET /exit HTTP/1.1");
            for line in request {
                if line?.is_empty() {
                    break;
                }
            }
            stream.write_all(b"HTTP/1.1 204 OK\r\nConnection: close\r\n\r\n")?;
            if stop {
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
        let mut observation = Agent::observe(&account, &item)?.context("missing observation")?;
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

#[test]
fn an_exit_between_heartbeats_preserves_the_live_sibling() -> Result<()> {
    use std::{collections::BTreeMap, net::TcpStream};

    let dir = tempfile::tempdir()?;
    let approved = json!({"RESTART_TEST_BINARY": std::env::current_exe()?});
    let plan = format!(
        r#"{PLAN}  api:
    command: 'exec "$RESTART_TEST_BINARY" --exact machine::account::restart::tests::recheck_after_withdrawal'
    http: {{subdomain: api, healthcheck: /}}
"#
    );
    let mut f = Fixture::start(&dir.path().canonicalize()?, &approved, 29500, &plan)?;
    let account = &f.machine.accounts[0];
    let agent = Agent::new(account.clone(), f.machine.clone());
    let item = Catalog::open(account, false)?.get(f.launch.checkout.id)?;
    let refresh = || -> Result<_> {
        let observation = Agent::observe(account, &item)?.context("lost the entire run")?;
        let (mut runs, _) = agent.routes.write().unwrap().refresh(vec![observation]);
        Ok(runs.pop().context("no live service")?.bindings)
    };
    let endpoints = &f.launch.allocation.endpoints;
    let web = endpoints["web"].0.binding;
    let (api, port) = &endpoints["api"];
    let before = refresh()?;
    ensure!(before.len() == 2 && before.contains_key(&api.binding));
    let preserved = [(web, before[&web])]
        .into_iter()
        .collect::<BTreeMap<_, _>>();

    // The owner has not ticked yet. Its last Ready report still has both stamps.
    let mut client = TcpStream::connect(("127.0.0.1", *port))?;
    client.write_all(b"GET /exit HTTP/1.1\r\nHost: localhost\r\n\r\n")?;
    until(|| Ok(!crate::process::VerifiedListener::bound(*port)?))?;
    let stale_ready = refresh();
    f.report.phase = Phase::Degraded;
    f.graph.tick(|_| Ok(()))?;
    f.report.save(&f.root, Some(&f.graph))?;
    let degraded = refresh();
    f.graph.stop();
    until(|| {
        f.graph.tick(|_| Ok(()))?;
        Ok(f.graph.finished().is_some())
    })?;
    assert_eq!(stale_ready?, preserved);
    assert_eq!(degraded?, preserved);
    Ok(())
}
