//! Disposable loopback diagnostics. Use the production data socket, peer
//! checks, authenticated frames and forwarding path. The control session
//! and supervisor heartbeats are synthetic and both peers run in this test.
pub(super) mod profile;
use super::*;
use crate::{
    ingress::{Access, Backend, Channel, Listener, LocalRequest, Opening, Publication},
    machine::{account::Phase, edge::protocol::Session, policy},
    process::Identity,
    state::private::Lock,
};
use rustls::{
    pki_types::PrivatePkcs8KeyDer, server::ResolvesServerCertUsingSni, sign::CertifiedKey,
};
use std::{
    io::{BufRead, BufReader, Write},
    net::Ipv4Addr,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    process::{Command, Stdio},
};
use tokio::{net::TcpListener, time::interval};

struct LocalApp {
    data: ipc::Data,
    pooled: bool,
}

impl Backend for LocalApp {
    fn open(&self) -> Opening<'_> {
        self.dial(None, None)
    }
    fn local(&self, request: LocalRequest, control: Option<Channel>) -> Option<Opening<'_>> {
        self.pooled.then(|| self.dial(Some(request), control))
    }
}
impl LocalApp {
    fn dial(&self, local: Option<LocalRequest>, control: Option<Channel>) -> Opening<'_> {
        Box::pin(async move {
            let started = std::time::Instant::now();
            let retained = control.is_some();
            let socket = self.data.connect(local, control).await?;
            let warm = local.is_some_and(|r| matches!(r.connection, LocalConnection::Check(_)));
            let elapsed = started.elapsed();
            if warm {
                profile::record(
                    if retained {
                        "retained_channel"
                    } else {
                        "first_check"
                    },
                    elapsed,
                );
            }
            profile::record(if warm { "reuse_total" } else { "new_total" }, elapsed);
            Ok(socket)
        })
    }
}

// Keep every process private to this test. A failed assertion or deadline
// must also stop and reap the children, including a server stuck in startup.
struct Child(std::process::Child);

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Child {
    fn driver(root: &std::path::Path, mode: Mode) -> Result<Self> {
        let mut cmd = Command::new("node");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/native");
        match mode {
            Mode::Single => cmd.arg(path.join("latency.mjs")).arg("single"),
            Mode::Scale => cmd.arg(path.join("latency.mjs")).arg("scale"),
            Mode::Assets => cmd.arg(path.join("rails-latency.mjs")).arg("assets"),
            Mode::Pairs => cmd.arg(path.join("rails-latency.mjs")).arg("pairs"),
            Mode::Browser => cmd.arg(path.join("rails-browser.mjs")),
        };
        cmd.env_clear();
        let extra: &[&str] = match mode {
            Mode::Single | Mode::Pairs => {
                &["PARCELA_P95_BUDGET_MS", "PARCELA_PAIRED_P95_BUDGET_MS"]
            }
            Mode::Browser => &[
                "PARCELA_CHROMIUM_EXECUTABLE",
                "PLAYWRIGHT_BROWSERS_PATH",
                "PARCELA_PLAYWRIGHT_MODULE",
                "PARCELA_RAILS_BUDGET_MS",
            ],
            _ => &[],
        };
        for var in std::iter::once("PARCELA_TEST_CPU_WORKERS").chain(extra.iter().copied()) {
            if let Some(value) = std::env::var_os(var) {
                cmd.env(var, value);
            }
        }
        Self::spawn(root, cmd)
    }

    fn service(root: &std::path::Path, binding: Uuid, rails: bool) -> Result<Self> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut cmd = Command::new(if rails { "ruby" } else { "node" });
        cmd.env_clear();
        if rails {
            cmd.arg(path.join("tests/fixtures/rails-latency/app.rb"))
                .env("PARCELA_TEST_SITE", binding.to_string());
        } else {
            cmd.arg(path.join("scripts/native/latency.mjs"))
                .args(["app", &binding.to_string()]);
        }
        Self::spawn(root, cmd)
    }

    fn spawn(root: &std::path::Path, mut command: Command) -> Result<Self> {
        Ok(Self(
            command
                .current_dir(root)
                .env("PATH", std::env::var_os("PATH").context("missing PATH")?)
                .env("TMPDIR", root)
                .env("HOME", root)
                .env("PARCELA_NO_TRUST", "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .process_group(0)
                .spawn()?,
        ))
    }

    async fn listener(&mut self) -> Result<VerifiedListener> {
        let service = Identity::read(self.0.id())?.context("missing test app")?;
        let stdout = self.0.stdout.take().unwrap();
        let port = tokio::task::spawn_blocking(move || -> Result<u16> {
            let mut port = String::new();
            BufReader::new(stdout).read_line(&mut port)?;
            Ok(port.trim().parse()?)
        })
        .await??;
        VerifiedListener::pin(&service, port)?.context("app not listening")
    }
}

#[test]
#[ignore = "opt-in loopback latency measurement, requires Node 24+"]
fn warm_requests() -> Result<()> {
    benchmark(Mode::Single)
}

#[test]
#[ignore = "opt-in loopback workload with 12 or 24 Node 24+ services"]
fn sibling_worktrees() -> Result<()> {
    benchmark(Mode::Scale)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Mode {
    Single,
    Scale,
    Assets,
    Pairs,
    Browser,
}

#[test]
#[ignore = "opt-in Rails importmap workload, requires Ruby and Node"]
fn rails_assets() -> Result<()> {
    benchmark(Mode::Assets)
}

#[test]
#[ignore = "opt-in simultaneous Rails health checks, requires Ruby and Node"]
fn rails_pairs() -> Result<()> {
    benchmark(Mode::Pairs)
}

#[test]
#[ignore = "opt-in Rails browser navigation, requires Ruby, Node and headless Chromium"]
fn rails_browser() -> Result<()> {
    benchmark(Mode::Browser)
}

fn benchmark(mode: Mode) -> Result<()> {
    crate::machine::cli::request_runtime(2)?
        .block_on(async { timeout(Duration::from_secs(180), measure(mode)).await? })
}

#[derive(serde::Serialize)]
struct Site {
    direct: u16,
    name: String,
    binding: Uuid,
}

fn refresh(agent: &Agent, checkouts: &[Observation]) -> Result<HashMap<Uuid, (Uuid, Uuid)>> {
    let observed = ipc::stamp()?;
    let observations = checkouts
        .iter()
        .map(|c| {
            let mut report = c.report.clone();
            report.observed = observed;
            Observation {
                root: c.root.clone(),
                report,
                generation: c.generation,
                services: c.services.clone(),
            }
        })
        .collect();
    let (runs, _) = agent.routes.write().unwrap().refresh(observations);
    Ok(runs
        .into_iter()
        .flat_map(|run| {
            run.bindings
                .into_iter()
                .map(move |(id, handle)| (id, (run.run, handle)))
        })
        .collect())
}

fn history(agent: &Agent, open: &Open, mode: Mode) -> Result<()> {
    let local = agent.routes.read().unwrap().binding(open)?.local.clone();
    let summary = local.snapshot().context("missing local timing samples")?;
    ensure!(
        summary["reused"].as_u64().unwrap() > 0,
        "no connection reuse"
    );
    if matches!(mode, Mode::Browser | Mode::Assets) {
        eprintln!("Recent local responses: {summary}");
    } else if mode == Mode::Scale {
        ensure!(
            summary["count"].as_u64().unwrap() >= 100,
            "route lost timing history"
        );
    } else {
        ensure!(summary["count"] == 128, "missing timing history");
        eprintln!("Last 128 responses: {summary}");
    }
    Ok(())
}

// These physical folders model sibling checkouts. The registrations and
// supervisor heartbeats are synthetic. One test process owns four locks,
// but each service has an independent process group and verified listener.
// Keep unrelated, idle loopback connections out of the application
// process. No data is sent. Abort our test pairs on drop so a later trial
// doesn't inherit hundreds of extra TIME_WAIT records.
async fn background_sockets() -> Result<Vec<(tokio::net::TcpStream, tokio::net::TcpStream)>> {
    use tokio::net::TcpStream;
    let count = match std::env::var("PARCELA_TEST_TCP_PAIRS") {
        Err(std::env::VarError::NotPresent) => return Ok(Vec::new()),
        value => value?.parse::<usize>()?,
    };
    ensure!(
        (1..=1024).contains(&count),
        "PARCELA_TEST_TCP_PAIRS must be 1..1024"
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let mut pairs = Vec::with_capacity(count);
    for _ in 0..count {
        let client = TcpStream::connect(listener.local_addr()?).await?;
        let (server, peer) = listener.accept().await?;
        ensure!(peer == client.local_addr()?, "unexpected fixture peer");
        server.set_zero_linger()?;
        pairs.push((server, client));
    }
    eprintln!("Idle loopback pairs: {count}");
    Ok(pairs)
}

async fn measure(mode: Mode) -> Result<()> {
    let scale = mode == Mode::Scale;
    let rails = matches!(mode, Mode::Pairs | Mode::Assets | Mode::Browser);
    let pooled = mode != Mode::Assets || std::env::var_os("PARCELA_TEST_NO_POOL").is_none();
    eprintln!("Verified native data channel, connection pooling={pooled}");
    let _pairs = background_sockets().await?;
    let _profile = profile::start();
    let home = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let root = home.path();
    let mut driver = Child::driver(root, mode)?;
    let mut apps = Vec::new();
    let mut locks = Vec::new();
    let mut checkouts = Vec::new();
    let mut sites = Vec::new();
    let layout: &[&str] = if scale {
        const CHECKOUTS: [&str; 8] = [
            "alpha/main",
            "alpha/review",
            "beta/main",
            "beta/review",
            "gamma/main",
            "gamma/review",
            "delta/main",
            "delta/review",
        ];
        match std::env::var("PARCELA_TEST_PROJECTS").as_deref() {
            Err(std::env::VarError::NotPresent) | Ok("2") => &CHECKOUTS[..4],
            Ok("4") => &CHECKOUTS,
            _ => anyhow::bail!("PARCELA_TEST_PROJECTS must be 2 or 4"),
        }
    } else if rails {
        &["rails-a", "rails-b"]
    } else {
        &["latency"]
    };
    let services: &[&str] = if scale {
        &["web", "api", "assets"]
    } else {
        &["app"]
    };
    for folder in layout {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir)?;
        let lock = Lock::acquire(&dir.join("owner.lock"))?;
        let mut report = Report::starting(Uuid::new_v4(), &lock)?;
        report.phase = Phase::Ready;
        report.reached_ready = true;
        locks.push(lock);
        let mut listeners = BTreeMap::new();
        for &service in services {
            let binding = Uuid::new_v4();
            let (name, listener) = if scale || rails {
                let mut app = Child::service(&dir, binding, rails)?;
                let listener = app.listener().await?;
                apps.push(app);
                (
                    if rails {
                        format!("{folder}.localhost")
                    } else {
                        format!("{}-{service}.localhost", folder.replace('/', "-"))
                    },
                    listener,
                )
            } else {
                ("latency.localhost".into(), driver.listener().await?)
            };
            sites.push(Site {
                name,
                binding,
                direct: listener.address().port(),
            });
            listeners.insert(service.to_owned(), (binding, listener));
        }
        checkouts.push(Observation {
            root: dir,
            report,
            generation: 1,
            services: listeners,
        });
    }

    let mut policy = policy::tests::fixture();
    policy.edge_uid = ipc::uid();
    let mut account = policy.accounts[0].clone();
    account.streams = 128;
    account.fixture_state = Some(root.join("state"));
    let agent = Arc::new(Agent::new(account, policy));
    let mut bindings = refresh(&agent, &checkouts)?;
    ensure!(bindings.len() == sites.len(), "missing service binding");
    let names: Vec<_> = sites.iter().map(|s| s.name.clone()).collect();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let key = rcgen::generate_simple_self_signed(names.clone())?;
    let mut resolver = ResolvesServerCertUsingSni::new();
    let cert = CertifiedKey::from_der(
        vec![key.cert.der().clone()],
        PrivatePkcs8KeyDer::from(key.signing_key.serialize_der()).into(),
        &provider,
    )?;
    for name in &names {
        resolver.add(name, cert.clone())?;
    }
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = socket.local_addr()?.port();
    let (edge, registry) = Listener::local(vec![socket], Arc::new(resolver), provider)?;
    let session = Session {
        epoch: Uuid::new_v4(),
        id: Uuid::new_v4(),
    };
    let socket = root.join("d");
    let data = UnixListener::bind(&socket)?;
    let (outgoing, incoming) = tokio::try_join!(UnixStream::connect(&socket), data.accept())?;
    let peer = ipc::peer(&outgoing)?;
    let proof = Uuid::new_v4();
    agent
        .link
        .fixture_session(crate::machine::account::link::Peer {
            identity: ipc::peer(&incoming.0)?,
            session,
            proof,
        });
    drop((outgoing, incoming));
    let mut active = Vec::new();
    for (index, site) in sites.iter().enumerate() {
        let (run, handle) = bindings[&site.binding];
        let open = Open {
            local: None,
            run,
            generation: 1,
            protocol: ipc::VERSION,
            session,
            handle,
        };
        let claim = registry.reserve(
            &site.name,
            agent.account.id,
            site.binding,
            agent.account.streams,
        )?;
        let lease = claim.bind(
            Publication {
                run: 1 + (index / services.len()) as u64,
                revision: 1,
            },
            Arc::new(LocalApp {
                data: ipc::Data {
                    socket: socket.clone(),
                    peer,
                    proof,
                    open,
                },
                pooled,
            }),
            Access::Local,
        )?;
        active.push((open, lease));
    }
    let config = serde_json::json!({"sites": sites, "port": port, "ca": key.cert.pem()});
    writeln!(driver.0.stdin.as_mut().unwrap(), "{config}")?;
    let mut heartbeat = interval(Duration::from_millis(200));
    tokio::select! {
        result = serve(agent.clone(), data) => { result?; anyhow::bail!("user service stopped") }
        result = edge.run() => { result?; anyhow::bail!("listener stopped") }
        result = async {
            let mut withdrawn = false;
            loop {
                heartbeat.tick().await;
                for (_, lease) in &active {
                    ensure!(lease.renew(), "route expired");
                }
                ensure!(refresh(&agent, &checkouts)? == bindings, "publication changed");
                if scale && !withdrawn && root.join("withdraw").try_exists()? {
                    // The client keeps its HTTPS connections open while we
                    // remove one run and renew every unaffected service.
                    let first = checkouts.remove(0);
                    for (open, lease) in active.drain(..first.services.len()) {
                        ensure!(open.run == first.report.run, "wrong withdrawal");
                        if pooled { history(&agent, &open, mode)?; }
                        lease.withdraw().await?;
                    }
                    for (binding, _) in first.services.values() {
                        bindings.remove(binding);
                    }
                    ensure!(refresh(&agent, &checkouts)? == bindings, "sibling changed");
                    writeln!(driver.0.stdin.as_mut().unwrap(), "withdrawn")?;
                    withdrawn = true;
                }
                if let Some(status) = driver.0.try_wait()? {
                    ensure!(status.success(), "benchmark failed: {status}");
                    ensure!(withdrawn == scale, "missing withdrawal");
                    for (open, lease) in active {
                        if pooled { history(&agent, &open, mode)?; }
                        lease.withdraw().await?;
                    }
                    agent.routes.write().unwrap().refresh(Vec::new());
                    ensure!(agent.routes.read().unwrap().targets.is_empty(), "leaked route");
                    return Ok(());
                }
            }
        } => result,
    }
}
