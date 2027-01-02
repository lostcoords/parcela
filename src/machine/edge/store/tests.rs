use super::*;
use crate::machine::policy::Local;
use std::{
    net::{Ipv4Addr, TcpListener},
    sync::{Barrier, OnceLock},
};
use tempfile::TempDir;

fn lookup(path: &Path, policy: &Machine, name: &str, binding: Uuid) -> Result<bool> {
    Ok(assignment(path, policy, name, binding)?.is_some())
}

fn account(n: u32) -> Account {
    Account {
        fixture_state: None,
        id: Uuid::new_v4(),
        alias: format!("user{n}"),
        login: format!("user{n}"),
        uid: n,
        gid: n,
        enabled: true,
        streams: 32,
        max_runs: 3,
        max_names: 5,
        #[cfg(not(target_os = "macos"))]
        proof_gid: n + 100,
        #[cfg(target_os = "macos")]
        os_uuid: Uuid::new_v4(),
        allow_lan: false,
        headless: false,
        proof_sha256: "0".repeat(64),
    }
}

fn fixture() -> (TempDir, Machine, Store, Plan) {
    let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let machine = Machine {
        schema: 1,
        id: Uuid::new_v4(),
        revision: 1,
        edge_uid: uid,
        issuer_uid: 981,
        #[cfg(target_os = "macos")]
        service_ids: crate::machine::policy::ServiceIds::new(),
        local: Local::default(),
        backend: Backend::default(),
        lan: None,
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        tailnet: None,
        accounts: vec![account(1001), account(1002)],
    };
    let store = Store::fixture(root.path(), &machine).unwrap();
    let plan = Plan {
        workspace: Uuid::new_v4(),
        run: Uuid::new_v4(),
        services: BTreeMap::from([("web".into(), "a".repeat(150))]),
        ports: Vec::new(),
    };
    (root, machine, store, plan)
}

impl Store {
    pub(in crate::machine) fn fixture(dir: &Path, machine: &Machine) -> Result<Self> {
        let staged = tempfile::NamedTempFile::new_in(dir)?;
        initialize(staged.path(), machine)?;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o640))?;
        let path = dir.join("test");
        staged.persist_noclobber(&path)?;
        Self::at(path, machine)
    }
}

#[test]
fn health_reads_only_the_callers_current_reservations() -> Result<()> {
    let (_root, m, store, plan) = fixture();
    let (alice, bob) = (&m.accounts[0], &m.accounts[1]);
    let usage = |owner| store.usage(owner, m.revision);
    assert_eq!(usage(alice.id)?, (0, 0, None));
    assert!(store.names()?.is_empty());
    let dashboard = Some(store.dashboard(alice)?);
    store.prepare(&m, alice, &plan)?;
    assert_eq!(usage(bob.id)?, (0, 0, None));
    assert_eq!(usage(alice.id)?, (1, 1, dashboard.clone()));
    assert!(store.usage(alice.id, m.revision + 1).is_err());
    store.finish(alice.id, plan.run)?;
    assert_eq!(usage(alice.id)?, (0, 1, dashboard.clone()));
    let review = store.retirement(&m, alice.id, plan.workspace)?;
    store.retire(&m, alice.id, plan.workspace, &review.digest)?;
    assert_eq!(usage(alice.id)?, (0, 0, dashboard.clone()));
    let worker = Plan {
        workspace: Uuid::new_v4(),
        run: Uuid::new_v4(),
        services: BTreeMap::new(),
        ports: Vec::new(),
    };
    store.prepare(&m, alice, &worker)?;
    store.close(alice.id, worker.run)?;
    assert_eq!(usage(alice.id)?, (1, 0, dashboard.clone()));
    store.finish(alice.id, worker.run)?;
    assert_eq!(usage(alice.id)?, (0, 0, dashboard));
    Ok(())
}

#[test]
fn retry_keeps_ownership_and_replacement_retires_old_browser_state() -> Result<()> {
    let (_root, m, s, mut p) = fixture();
    let (alice, bob) = (&m.accounts[0], &m.accounts[1]);
    let first = s.prepare(&m, alice, &p)?;
    assert_eq!(first, s.prepare(&m, alice, &p)?);
    assert_eq!(first, s.allocation(alice.id, p.run)?);
    assert!(s.allocation(bob.id, p.run).is_err());
    let host = &first.endpoints["web"].0;
    assert_eq!(host.hostname.split('.').next().unwrap().len(), 63);
    assert!(lookup(&s.path, &m, &host.hostname, host.binding)?);
    assert!(!lookup(&s.path, &m, &host.hostname, Uuid::new_v4())?);
    let second = s.prepare(&m, bob, &p)?;
    assert_ne!(host.hostname, second.endpoints["web"].0.hostname);
    assert_ne!(first.endpoints["web"].1, second.endpoints["web"].1);
    let review = s.retirement(&m, alice.id, p.workspace)?;
    assert!(s.retire(&m, alice.id, p.workspace, &review.digest).is_err());
    p.services.insert("web".into(), "new-name".into());
    assert!(s.prepare(&m, alice, &p).is_err());
    let old = p.run;
    s.finish(alice.id, p.run)?;
    let s = Store::at(s.path, &m)?;
    assert!(s.prepare(&m, alice, &p).is_err());
    p.run = Uuid::new_v4();
    let next = s.prepare(&m, alice, &p)?;
    assert_eq!(host, &next.endpoints["web"].0);
    assert!(next.generation > first.generation);
    s.finish(alice.id, old)?;
    assert_eq!(next, s.allocation(alice.id, p.run)?);
    s.finish(alice.id, p.run)?;
    assert_eq!(
        s.retire(&m, alice.id, p.workspace, &review.digest)?.1,
        [host.binding]
    );
    assert!(!lookup(&s.path, &m, &host.hostname, host.binding)?);
    p.run = Uuid::new_v4();
    assert!(s.prepare(&m, alice, &p).is_err());
    p.workspace = Uuid::new_v4();
    assert_ne!(s.prepare(&m, alice, &p)?.endpoints["web"].0, *host);
    Ok(())
}

#[test]
fn retirement_includes_historical_names_only_for_this_registration() -> Result<()> {
    let (_root, mut machine, store, mut plan) = fixture();
    let (alice, bob) = (&machine.accounts[0], &machine.accounts[1]);
    let workspace = plan.workspace;
    assert!(store.retirement(&machine, alice.id, Uuid::nil()).is_err());
    store.dashboard(alice)?;
    let sibling = Plan {
        workspace: Uuid::new_v4(),
        run: Uuid::new_v4(),
        ..plan.clone()
    };
    let other = store.prepare(&machine, alice, &sibling)?;
    let foreign = store.prepare(&machine, bob, &plan)?;
    let original = store.prepare(&machine, alice, &plan)?;
    store.finish(alice.id, plan.run)?;
    let review = store.retirement(&machine, alice.id, workspace)?;
    assert_eq!(review.local_urls, [original.endpoints["web"].0.url(1443)]);
    assert!(!review.retired);

    plan.run = Uuid::new_v4();
    plan.services = BTreeMap::from([("api".into(), "api".into())]);
    let next = store.prepare(&machine, alice, &plan)?;
    let remaining = BTreeMap::from([(
        sibling.workspace,
        vec![other.endpoints["web"].0.hostname.clone()],
    )]);
    let mut all = remaining.clone();
    all.insert(
        workspace,
        vec![
            next.endpoints["api"].0.hostname.clone(),
            original.endpoints["web"].0.hostname.clone(),
        ],
    );
    assert_eq!(store.reservations(&machine, alice.id)?, all);
    assert_eq!(
        store.reservations(&machine, bob.id)?,
        BTreeMap::from([(workspace, vec![foreign.endpoints["web"].0.hostname.clone()])])
    );
    store.finish(alice.id, plan.run)?;
    plan.run = Uuid::new_v4();
    plan.services.clear();
    store.prepare(&machine, alice, &plan)?;
    store.finish(alice.id, plan.run)?;
    assert_eq!(store.reservations(&machine, alice.id)?, all);
    assert_eq!(
        store
            .retire(&machine, alice.id, workspace, &review.digest)
            .unwrap_err()
            .to_string(),
        "reservations_changed"
    );
    let both = store.retirement(&machine, alice.id, workspace)?;
    assert!(!both.retired);
    assert_eq!(
        both.local_urls,
        [
            original.endpoints["web"].0.url(1443),
            next.endpoints["api"].0.url(1443)
        ]
    );
    machine.local.port = 443;
    machine.revision += 1;
    assert!(store.reservations(&machine, alice.id).is_err());
    store.sync_policy(&machine)?;
    assert!(
        store
            .retire(&machine, alice.id, workspace, &both.digest)
            .is_err()
    );
    let fresh = store.retirement(&machine, alice.id, workspace)?;
    assert_eq!(
        fresh.local_urls,
        [
            original.endpoints["web"].0.url(443),
            next.endpoints["api"].0.url(443)
        ]
    );
    for _ in 0..2 {
        let (retired, bindings) = store.retire(&machine, alice.id, workspace, &fresh.digest)?;
        assert!(retired.retired);
        assert_eq!(retired.local_urls, fresh.local_urls);
        assert_eq!(
            bindings,
            [
                original.endpoints["web"].0.binding,
                next.endpoints["api"].0.binding
            ]
        );
        assert_eq!(store.retirement(&machine, alice.id, workspace)?, retired);
        assert_eq!(store.reservations(&machine, alice.id)?, remaining);
    }
    for (owner, id) in [(alice.id, sibling.workspace), (bob.id, workspace)] {
        let unaffected = store.retirement(&machine, owner, id)?;
        assert!(!unaffected.retired);
        assert_eq!(unaffected.local_urls.len(), 1);
    }
    Ok(())
}

#[test]
fn retirement_never_truncates_a_review_or_silently_adds_a_service() -> Result<()> {
    use crate::machine::policy::MAX_NAMES;

    let (_root, machine, store, plan) = fixture();
    let owner = machine.accounts[0].id;
    let workspace = plan.workspace;
    // Seed the historical maximum, even though today's account quota is lower.
    let insert = |range: std::ops::Range<usize>| {
        store.change(|tx| {
            let mut add = tx.prepare(
                "INSERT INTO names(binding,hostname,account,workspace,service) VALUES (?1,?2,?3,?4,?5)",
            )?;
            for n in range {
                let binding = Uuid::new_v4();
                let host = format!("app-{}.localhost", suffix(owner, binding, 10));
                add.execute(params![binding.to_string(), host, owner.to_string(), workspace.to_string(), format!("web-{n}")])?;
            }
            Ok(())
        })
    };
    insert(0..MAX_NAMES)?;
    let review = || store.retirement(&machine, owner, workspace);
    let retire = |digest: &str| store.retire(&machine, owner, workspace, digest);
    let original = review()?;
    assert_eq!(original.local_urls.len(), MAX_NAMES);
    assert_eq!(
        store.reservations(&machine, owner)?[&workspace].len(),
        MAX_NAMES
    );
    assert!(original.service_definitions.is_empty());
    store.change(|tx| {
        tx.execute(
            "INSERT INTO service_assignments SELECT binding FROM names",
            [],
        )?;
        Ok(())
    })?;
    let changed = review()?;
    assert_eq!(changed.local_urls, original.local_urls);
    assert_eq!(changed.service_definitions.len(), MAX_NAMES);
    assert_eq!(
        retire(&original.digest).unwrap_err().to_string(),
        "reservations_changed"
    );
    insert(MAX_NAMES..MAX_NAMES + 1)?;
    assert!(store.reservations(&machine, owner).is_err());
    assert!(review().is_err());
    assert!(retire(&changed.digest).is_err());
    assert_eq!(store.usage(owner, machine.revision)?.1, MAX_NAMES + 1);
    Ok(())
}

#[test]
fn retirement_without_names_preserves_the_tombstone_and_scope() -> Result<()> {
    let (_root, machine, store, plan) = fixture();
    let alice = &machine.accounts[0];
    let empty = store.retirement(&machine, alice.id, plan.workspace)?;
    assert!(!empty.retired && empty.local_urls.is_empty());
    assert!(
        store
            .retire(&machine, alice.id, Uuid::new_v4(), &empty.digest)
            .is_err()
    );
    assert!(
        store
            .retire(
                &machine,
                machine.accounts[1].id,
                plan.workspace,
                &empty.digest
            )
            .is_err()
    );
    store.retire(&machine, alice.id, plan.workspace, &empty.digest)?;
    let retry = store.retirement(&machine, alice.id, plan.workspace)?;
    assert!(retry.retired && retry.local_urls.is_empty());
    assert_eq!(retry.digest, empty.digest);
    assert!(store.prepare(&machine, alice, &plan).is_err());
    Ok(())
}

#[test]
fn policy_is_ordered_and_a_disabled_identity_loses_issuer_authority() -> Result<()> {
    let (root, mut m, s, p) = fixture();
    let original = m.clone();
    let account = &original.accounts[0];
    let name = s.dashboard(account)?;
    assert_eq!(name.hostname.len(), "parcela-.localhost".len() + 16);
    assert_eq!(s.dashboard(account)?, name);
    assert!(lookup(&s.path, &m, &name.hostname, name.binding)?);
    m.accounts[0].enabled = false;
    m.revision += 1;
    assert!(!lookup(&s.path, &m, &name.hostname, name.binding)?);
    s.sync_policy(&m)?;
    assert!(s.sync_policy(&original).is_err());
    assert!(s.prepare(&original, account, &p).is_err());
    assert!(s.dashboard(account).is_err());
    m.id = Uuid::new_v4();
    assert!(Store::at(root.path().join("test"), &m).is_err());
    Ok(())
}

#[test]
fn one_port_has_one_winner_including_after_restart_and_interrupted_prepare() -> Result<()> {
    let (_root, mut m, s, p) = fixture();
    // A reusable IPv4 listener may select a port still in TIME_WAIT or
    // occupied on IPv6. Check the allocator's actual eligibility rule
    // before starting the single competition.
    let port = (0..32)
        .find_map(|_| {
            let busy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
            let port = busy.local_addr().ok()?.port();
            m.backend = Backend {
                first: port,
                last: port,
            };
            assert_eq!(
                s.prepare(&m, &m.accounts[0], &p).unwrap_err().to_string(),
                "no_free_backend_ports"
            );
            drop(busy);
            crate::state::ports::available_for_project(port).then_some(port)
        })
        .context("no eligible dual-stack loopback port for the competition")?;
    let mut too_many = p.clone();
    too_many.ports.push("db".into());
    assert!(s.prepare(&m, &m.accounts[0], &too_many).is_err());
    assert!(s.names()?.is_empty());
    let ready = Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let start = |i| {
            ready.wait();
            s.prepare(&m, &m.accounts[i], &p)
        };
        let a = scope.spawn(move || start(0));
        let b = scope.spawn(move || start(1));
        [a.join().unwrap(), b.join().unwrap()]
    });
    let winner = usize::from(results[1].is_ok());
    assert!(
        results[winner].is_ok() && results[1 - winner].is_err(),
        "contenders for port {port}: {results:?}"
    );
    let reopened = Store::at(s.path.clone(), &m)?;
    assert!(reopened.prepare(&m, &m.accounts[1 - winner], &p).is_err());
    reopened.finish(m.accounts[winner].id, p.run)?;
    assert_eq!(
        reopened.prepare(&m, &m.accounts[1 - winner], &p)?.endpoints["web"].1,
        port
    );
    Ok(())
}

#[test]
fn worker_only_runs_need_no_hostname_or_port() -> Result<()> {
    let (_root, m, s, mut p) = fixture();
    p.services.clear();
    let a = s.prepare(&m, &m.accounts[0], &p)?;
    assert!(a.endpoints.is_empty() && a.ports.is_empty());
    assert!(s.names()?.is_empty());
    Ok(())
}

#[test]
fn restart_never_recreates_a_lost_registry_or_table() -> Result<()> {
    let (_root, m, s, _) = fixture();
    let conn = Connection::open(&s.path)?;
    conn.execute("DROP TABLE ports", [])?;
    drop(conn);
    assert!(Store::at(s.path.clone(), &m).is_err());
    fs::write(&s.path, [])?;
    assert!(Store::at(s.path.clone(), &m).is_err());
    assert_eq!(fs::metadata(&s.path)?.len(), 0);
    fs::remove_file(&s.path)?;
    assert!(Store::at(s.path.clone(), &m).is_err());
    assert!(!s.path.exists());
    Ok(())
}

#[test]
fn administrative_maintenance_blocks_prepare_and_boot_clears_only_leases() -> Result<()> {
    let (root, m, s, p) = fixture();
    let guard = crate::state::private::Lock::exclusive(File::open(root.path())?)?;
    let a = &m.accounts[0];
    assert!(s.prepare(&m, a, &p).is_err());
    drop(guard);
    s.prepare(&m, a, &p)?;
    assert_eq!(s.active_accounts()?, BTreeSet::from([a.id]));
    let conn = Connection::open(&s.path)?;
    conn.execute("UPDATE machine SET boot=?1", [Uuid::new_v4().to_string()])?;
    drop(conn);
    let reopened = Store::at(s.path.clone(), &m)?;
    assert!(reopened.active_accounts()?.is_empty());
    assert_eq!(reopened.names()?.len(), 1);
    assert!(reopened.prepare(&m, a, &p).is_err());
    Ok(())
}

#[test]
fn signer_excludes_other_listeners_bad_suffixes_and_stale_policy() -> Result<()> {
    let (_dir, mut m, s, p) = fixture();
    let owner = &m.accounts[0];
    let name = s.prepare(&m, owner, &p)?.endpoints["web"].0.clone();
    assert!(valid_assignment(
        owner.id,
        name.binding,
        &name.hostname,
        false
    ));
    assert!(!valid_assignment(
        m.accounts[1].id,
        name.binding,
        &name.hostname,
        false
    ));
    assert!(!valid_assignment(
        owner.id,
        name.binding,
        &name.hostname,
        true
    ));
    m.revision += 1;
    assert!(lookup(&s.path, &m, &name.hostname, name.binding).is_err());
    s.sync_policy(&m)?;
    let c = Connection::open(&s.path)?;
    for bad in [
        "other.localhost",
        "*.localhost",
        "parcela.local",
        "outside.invalid",
    ] {
        c.execute("UPDATE names SET hostname=?1", [bad])?;
        assert!(!lookup(&s.path, &m, bad, name.binding)?);
        assert!(s.reservations(&m, owner.id).is_err());
    }
    Ok(())
}

#[test]
fn preparation_fence_never_blocks_down_or_forgets_a_closing_run() -> Result<()> {
    let (root, m, s, mut p) = fixture();
    p.services.clear();
    let (alice, bob) = (&m.accounts[0], &m.accounts[1]);
    s.prepare(&m, alice, &p)?;
    let guard = crate::state::private::Lock::exclusive(File::open(root.path())?)?;
    assert!(s.prepare(&m, bob, &p).is_err());
    s.close(alice.id, p.run)?;
    assert_eq!(s.active_accounts()?, BTreeSet::from([alice.id]));
    s.finish(alice.id, p.run)?;
    assert!(s.active_accounts()?.is_empty());
    drop(guard);
    s.prepare(&m, bob, &p)?;
    assert_eq!(s.active_accounts()?, BTreeSet::from([bob.id]));
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn machine_never_promises_a_port_which_requires_socket_reuse() -> Result<()> {
    use std::{io::Read, net::TcpStream, time::Instant};
    let (_root, mut m, s, mut plan) = fixture();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let addr = listener.local_addr()?;
    let mut peer = TcpStream::connect(addr)?;
    drop(listener.accept()?);
    peer.read_to_end(&mut Vec::new())?;
    drop(peer);
    drop(listener);
    let limit = Instant::now() + Duration::from_secs(2);
    while TcpListener::bind(addr).is_err() {
        ensure!(
            Instant::now() < limit,
            "reusable HTTP probe never became available"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    m.backend = Backend {
        first: addr.port(),
        last: addr.port(),
    };
    for i in 0..2 {
        let error = s.prepare(&m, &m.accounts[i], &plan).unwrap_err();
        assert_eq!(error.to_string(), "no_free_backend_ports");
        assert!(s.active_accounts()?.is_empty() && s.names()?.is_empty());
        plan.services.clear();
        plan.ports.push("cache".into());
    }
    Ok(())
}

#[test]
fn colliding_normalized_names_survive_restart_and_keep_retired_tokens_reserved() -> Result<()> {
    let (_dir, machine, store, plan) = fixture();
    let plans = ["Feature/A", "feature-a"].map(|label| Plan {
        services: BTreeMap::from([("web".into(), label.into())]),
        ..plan.clone()
    });
    // Both accounts try the first writer's real suffix with distinct bindings.
    // Every successful reservation must still pass independent issuer validation.
    let first = OnceLock::new();
    let compete = |store: &Store, i: usize, plan: &Plan| -> Result<_> {
        let mut attempts = 0;
        let allocation = store.prepare_with_suffix(
            &machine,
            &machine.accounts[i],
            plan,
            |id, binding, width| {
                attempts += 1;
                if attempts == 1 {
                    first
                        .get_or_init(|| (i, suffix(id, binding, width)))
                        .1
                        .clone()
                } else {
                    suffix(id, binding, width)
                }
            },
        )?;
        Ok((allocation, attempts))
    };
    let ready = Barrier::new(2);
    let (a, b) = std::thread::scope(|scope| {
        let start = |i| {
            ready.wait();
            compete(&store, i, &plans[i])
        };
        let a = scope.spawn(move || start(0));
        let b = scope.spawn(move || start(1));
        (a.join().unwrap(), b.join().unwrap())
    });
    let results = [a?, b?];
    let &(winner, ref token) = first.get().unwrap();
    let other = 1 - winner;
    assert_eq!((results[winner].1, results[other].1), (1, 2));
    let original = &results[winner].0.endpoints["web"].0;
    assert_eq!(original.hostname, format!("feature-a-{token}.localhost"));
    assert_ne!(
        original.hostname,
        results[other].0.endpoints["web"].0.hostname
    );

    let store = Store::at(store.path, &machine)?;
    for (i, (allocation, _)) in results.iter().enumerate() {
        let owner = &machine.accounts[i];
        assert_eq!(&store.prepare(&machine, owner, &plans[i])?, allocation);
        let name = &allocation.endpoints["web"].0;
        assert!(name.hostname.starts_with("feature-a-"));
        assert_eq!(
            assignment(&store.path, &machine, &name.hostname, name.binding)?,
            Some(owner)
        );
    }
    let owner = machine.accounts[winner].id;
    store.finish(owner, plan.run)?;
    let review = store.retirement(&machine, owner, plan.workspace)?;
    let (retired, _) = store.retire(&machine, owner, plan.workspace, &review.digest)?;

    let store = Store::at(store.path, &machine)?;
    for label in ["feature-a", "different"] {
        let replacement = Plan {
            workspace: Uuid::new_v4(),
            run: Uuid::new_v4(),
            services: BTreeMap::from([("web".into(), label.into())]),
            ports: Vec::new(),
        };
        let (next, attempts) = compete(&store, other, &replacement)?;
        assert_eq!(attempts, 2);
        let name = &next.endpoints["web"].0;
        assert_ne!(suffix(machine.accounts[other].id, name.binding, 10), *token);
        assert!(lookup(&store.path, &machine, &name.hostname, name.binding)?);
    }
    assert_eq!(store.retirement(&machine, owner, plan.workspace)?, retired);
    assert!(!lookup(
        &store.path,
        &machine,
        &original.hostname,
        original.binding
    )?);
    assert_eq!(
        store.allocation(machine.accounts[other].id, plan.run)?,
        results[other].0
    );
    Ok(())
}

#[test]
fn exhausted_suffix_retries_roll_back_the_whole_preparation() -> Result<()> {
    let (_dir, mut machine, store, mut plan) = fixture();
    machine.accounts[1].max_runs = 1;
    machine.accounts[1].max_names = 2;
    let (alice, bob) = (&machine.accounts[0], &machine.accounts[1]);
    let original = store.prepare(&machine, alice, &plan)?;
    let (name, port) = &original.endpoints["web"];
    let token = suffix(alice.id, name.binding, 10);

    // Reserve all three ports and the first name before the second name fails.
    plan.services.insert("api".into(), "api".into());
    plan.ports.push("db".into());
    let mut bindings = HashSet::new();
    let error = store
        .prepare_with_suffix(&machine, bob, &plan, |id, binding, width| {
            assert!(bindings.insert(binding), "reused a failed binding");
            if bindings.len() == 1 {
                suffix(id, binding, width)
            } else {
                token.clone()
            }
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "name_conflict");
    assert_eq!(bindings.len(), 1 + 8);

    let store = Store::at(store.path, &machine)?;
    assert_eq!(store.usage(bob.id, machine.revision)?, (0, 0, None));
    assert!(store.allocation(bob.id, plan.run).is_err());
    assert_eq!(store.names()?, [(alice.id, name.clone())]);
    assert_eq!(store.allocation(alice.id, plan.run)?, original);
    let conn = connect(&store.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let leases = conn
        .prepare("SELECT port, generation FROM ports")?
        .query_map([], |row| Ok((row.get::<_, u16>(0)?, row.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(leases, [(*port, original.generation)]);

    let retry = store.prepare(&machine, bob, &plan)?;
    assert_eq!(retry.endpoints.len(), 2);
    assert!(retry.ports.contains_key("db"));
    assert_eq!(store.usage(bob.id, machine.revision)?, (1, 2, None));
    Ok(())
}

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
#[test]
fn tailnet_names_use_only_the_enrolled_endpoint_and_exact_selected_zone() -> Result<()> {
    let (_dir, machine, store, plan) = fixture();
    let owner = &machine.accounts[0];
    let allocation = store.prepare(&machine, owner, &plan)?;
    let local = &allocation.endpoints["web"].0;
    let tag = suffix(owner.id, local.binding, 10);
    let mut policy: crate::machine::policy::Tailnet = serde_json::from_value(serde_json::json!({
        "name":"parcela-zzzzzzzzzzzzzzzz",
        "device":{"fqdn":"parcela-zzzzzzzzzzzzzzzz-1.team.ts.net","node":"n1","tailnet":"t1","ips":["100.91.5.123"]},
        "names":"services","acknowledge_public_ct":true,"dashboard":{},"apps":[owner.id],"services":{},"zones":{}
    }))?;
    let planned = local.tailnet(owner.id, &policy)?;
    assert_eq!(planned.hostname, format!("app-{tag}.team.ts.net"));
    assert_eq!(planned.binding, local.binding);
    assert!(local.tailnet(machine.accounts[1].id, &policy).is_err());
    assert!(store.dashboard(owner)?.tailnet(owner.id, &policy).is_err());
    policy.names = crate::machine::policy::Naming::Domains;
    assert!(local.tailnet(owner.id, &policy).is_err());
    let long = format!("{}example", "test.".repeat(46));
    policy.zones.insert(
        owner.id,
        crate::machine::policy::Zone {
            aliases: Default::default(),
            suffix: long.clone(),
            certificate: "cert".into(),
            key: "key".into(),
        },
    );
    let domain = local.tailnet(owner.id, &policy)?;
    assert_eq!(domain.hostname.len(), 253);
    assert!(domain.hostname.ends_with(&format!("-{tag}.{long}")));
    Ok(())
}

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
#[test]
fn retired_service_names_follow_only_the_approved_binding_even_after_policy_removal() -> Result<()>
{
    let (_dir, mut machine, store, mut plan) = fixture();
    let alice = machine.accounts[0].clone();
    let bob = machine.accounts[1].id;
    plan.services.insert("docs".into(), "docs".into());
    plan.services.insert("local".into(), "preview".into());
    let allocation = store.prepare(&machine, &alice, &plan)?;
    let tag = |name: &str| suffix(alice.id, allocation.endpoints[name].0.binding, 10);
    let mut expected = vec![
        format!("svc:app-{}", tag("web")),
        format!("svc:app-{}", tag("docs")),
    ];
    expected.sort();
    store.finish(alice.id, plan.run)?;
    let before = store.retirement(&machine, alice.id, plan.workspace)?;
    assert!(before.service_definitions.is_empty());
    machine.tailnet = Some(serde_json::from_value(serde_json::json!({
        "name":"parcela-zzzzzzzzzzzzzzzz",
        "device":{"fqdn":"parcela-zzzzzzzzzzzzzzzz.team.ts.net","node":"n1","tailnet":"t1","ips":["100.91.5.123"]},
        "names":"services","acknowledge_public_ct":true,"dashboard":{},"apps":[alice.id, bob],
        "services":{
            (format!("app-{}.team.ts.net",tag("web"))):{"owner":alice.id,"ips":["100.91.5.1"],"sole_host":"n1"},
            (format!("app-{}.team.ts.net",tag("docs"))):{"owner":alice.id,"ips":["100.91.5.2"],"sole_host":"n1"},
            (format!("app-{}.team.ts.net",tag("local"))):{"owner":bob,"ips":["100.91.5.3"],"sole_host":"n1"}
        },"zones":{}
    }))?);
    machine.revision += 1;
    store.sync_policy(&machine)?;
    let review = store.retirement(&machine, alice.id, plan.workspace)?;
    assert_eq!(review.service_definitions, expected);
    assert!(
        store
            .retire(&machine, alice.id, plan.workspace, &before.digest)
            .is_err()
    );
    assert!(
        store
            .retirement(&machine, bob, plan.workspace)?
            .service_definitions
            .is_empty()
    );
    assert!(
        store
            .retirement(&machine, alice.id, Uuid::new_v4())?
            .service_definitions
            .is_empty()
    );
    machine.tailnet = None;
    machine.revision += 1;
    store.sync_policy(&machine)?;
    for _ in 0..2 {
        let (result, _) = store.retire(&machine, alice.id, plan.workspace, &review.digest)?;
        assert_eq!(result.service_definitions, expected);
    }
    let reopened = Store::at(store.path.clone(), &machine)?;
    assert_eq!(
        reopened
            .retirement(&machine, alice.id, plan.workspace)?
            .service_definitions,
        expected
    );
    Ok(())
}

#[test]
fn the_oldest_live_app_keeps_a_short_name_and_it_moves_on_retirement() -> Result<()> {
    let (_root, m, store, _) = fixture();
    let (alice, bob) = (&m.accounts[0], &m.accounts[1]);
    let again = |label: &str| Plan {
        workspace: Uuid::new_v4(),
        run: Uuid::new_v4(),
        services: BTreeMap::from([("web".into(), label.into())]),
        ports: Vec::new(),
    };
    let first = again("shop");
    let host = |owner, plan: &Plan| -> Result<Name> {
        Ok(store.prepare(&m, owner, plan)?.endpoints["web"].0.clone())
    };
    store.dashboard(alice)?;
    let original = host(alice, &first)?;
    let foreign = host(bob, &again("shop"))?;
    host(bob, &again("parcela"))?;
    let conn = connect(&store.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let full = |name: &Name| shortened(&conn, "shop.localhost", name.binding);
    assert_eq!(full(&original)?, Some(original.hostname.clone()));
    assert_eq!(full(&foreign)?, None);
    assert_eq!(
        store.short_names()?,
        HashMap::from([(original.binding, "shop.localhost".into())])
    );
    for name in [&original.hostname[..], "shop.local", "parcela.localhost"] {
        assert_eq!(shortened(&conn, name, original.binding)?, None);
    }
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    {
        let own = |owner: &Account, name: &Name| store.short_name(owner.id, name.binding);
        assert_eq!(own(bob, &foreign)?.as_deref(), Some("shop"));
        assert_eq!(own(alice, &foreign)?, None);
    }
    store.finish(alice.id, first.run)?;
    let review = store.retirement(&m, alice.id, first.workspace)?;
    store.retire(&m, alice.id, first.workspace, &review.digest)?;
    assert_eq!(full(&original)?, None);
    assert_eq!(full(&foreign)?, Some(foreign.hostname.clone()));
    Ok(())
}
