use super::*;
use crate::machine::policy;
use std::{
    fs::{self, Permissions},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    process::Command,
    sync::Barrier,
};
use tempfile::TempDir;

const INSTALLATION: Uuid = Uuid::from_u128(1);
const ALICE: Uuid = Uuid::from_u128(2);
const BOB: Uuid = Uuid::from_u128(3);
const ALICE_GRANT: Uuid = Uuid::from_u128(21);
const BOB_GRANT: Uuid = Uuid::from_u128(22);
const NET: &str = "private-network";
const NAME: &str = "parcela-zzzzzzzzzzzzzzzz.tailfixture.ts.net";

fn machine() -> Machine {
    let mut m = policy::tests::fixture();
    m.id = INSTALLATION;
    m.accounts[0].id = ALICE;
    m.accounts[0].headless = true;
    let mut bob = m.accounts[0].clone();
    bob.id = BOB;
    bob.alias = "bob".into();
    bob.login = "bob".into();
    bob.uid += 1;
    bob.gid += 1;
    bob.proof_gid += 1;
    bob.proof_sha256 = policy::digest(&[1; 64]);
    m.accounts.push(bob);
    m.tailnet = Some(
        serde_json::from_value(serde_json::json!({
            "name":"parcela-zzzzzzzzzzzzzzzz",
            "device":{"fqdn":NAME,"node":"tower","tailnet":NET,"ips":["100.99.98.97"]},
            "names":"services","acknowledge_public_ct":true,
            "dashboard":BTreeMap::from([(ALICE,ALICE_GRANT),(BOB,BOB_GRANT)]),
            "apps":[],"zones":{},"services":{}
        }))
        .unwrap(),
    );
    m
}

fn policy() -> Policy {
    let machine = machine();
    let mut p = Policy::new(&machine, machine.tailnet.as_ref().unwrap()).unwrap();
    // Use only the current test process and its disposable private directory.
    // SAFETY: getuid has no preconditions.
    p.edge_uid = unsafe { libc::getuid() };
    p
}

fn directory() -> TempDir {
    tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap()
}

fn fixture() -> (TempDir, Registry) {
    let dir = directory();
    let reg = Registry::initialize(dir.path(), policy()).unwrap();
    reg.restore_monitors(&[]).unwrap();
    (dir, reg)
}

fn session() -> Session {
    Session {
        epoch: Uuid::from_u128(10),
        id: Uuid::new_v4(),
    }
}

fn connect(reg: &Registry, owner: Uuid) -> Channel {
    let channel = reg.attach(owner, session()).unwrap();
    assert!(channel.reconcile(&[]).unwrap().is_empty());
    channel
}

fn monitor(n: u64) -> Monitor {
    Monitor {
        id: NonZeroU64::new(u64::MAX - n).unwrap(),
        node: format!("mac-{n}"),
        user: NonZeroU64::new(u64::MAX - 20 - n).unwrap(),
    }
}

fn proof(channel: &Channel, device: &Monitor, generation: u64) -> Proof {
    let peer = Peer::verified(
        channel.session.id,
        NET,
        &device.node,
        device.user.get(),
        generation,
    )
    .unwrap();
    Proof::verified(device.clone(), &peer).unwrap()
}

fn bind(owner: Uuid, device: &Monitor, digest: u8) -> Binding {
    Binding::new(
        Scope::new(INSTALLATION, owner, NET, NAME).unwrap(),
        &device.node,
        device.user.get(),
        [digest; 32],
    )
    .unwrap()
}

fn status(binding: &Binding) -> Status {
    Status {
        binding: binding.clone(),
        active: true,
        replacing: None,
    }
}

fn activate(channel: &Channel, device: &Monitor, digest: u8) -> Binding {
    let b = bind(channel.enrollment, device, digest);
    let p = proof(channel, device, 1);
    assert!(channel.stage(&p, None, &b).unwrap() == b);
    channel.activate(&p, &b).unwrap();
    b
}

#[test]
fn dispatch_requires_fresh_account_exact_peer_and_explicit_commit() -> Result<()> {
    let (_dir, reg) = fixture();
    let alice = reg.attach(ALICE, session())?;
    let p = monitor(1);
    let b = bind(ALICE, &p, 1);
    let verified = proof(&alice, &p, 1);
    assert!(alice.stage(&verified, None, &b).is_err());
    assert!(alice.reconcile(&[])?.is_empty());
    assert!(reg.attach(ALICE, session()).is_err());
    assert!(reg.attach(BOB, alice.session).is_err());
    assert!(
        reg.attach(
            BOB,
            Session {
                epoch: Uuid::new_v4(),
                ..session()
            }
        )
        .is_err()
    );
    let bob = connect(&reg, BOB);
    assert_eq!(reg.lookup(NET, &p)?, None);
    assert!(alice.stage(&proof(&bob, &p, 1), None, &b).is_err());
    assert!(alice.stage(&verified, None, &bind(BOB, &p, 1)).is_err());
    assert!(
        alice
            .stage(&verified, None, &bind(ALICE, &monitor(2), 1))
            .is_err()
    );
    assert!(Proof::verified(monitor(2), &verified.peer).is_err());
    alice.stage(&verified, None, &b)?;
    assert!(reg.lookup(NET, &p).is_err());
    assert!(alice.verify(&verified, &b).is_err());
    assert!(bob.snapshot()?.is_empty());
    assert!(bob.suspend(&b).is_err());
    assert!(bob.unbind(&b).is_err());
    assert!(bob.activate(&verified, &b).is_err());
    assert!(alice.activate(&proof(&alice, &p, 2), &b).is_err());
    assert!(alice.activate(&verified, &bind(ALICE, &p, 9)).is_err());
    alice.activate(&verified, &b)?;
    assert!(alice.activate(&verified, &b).is_err());
    assert_eq!(reg.lookup(NET, &p)?, Some(ALICE));
    assert!(alice.verify(&verified, &b)? == b);
    assert!(bob.verify(&verified, &b).is_err());
    assert!(alice.verify(&verified, &bind(ALICE, &p, 9)).is_err());
    assert!(reg.lookup("another", &p).is_err());
    for changed in [
        Monitor {
            user: monitor(2).user,
            ..p.clone()
        },
        Monitor {
            id: monitor(2).id,
            ..p.clone()
        },
        Monitor {
            node: monitor(2).node,
            ..p.clone()
        },
    ] {
        assert!(reg.lookup(NET, &changed).is_err());
    }
    drop(alice);
    assert!(reg.lookup(NET, &p).is_err());
    assert!(reg.monitors()? == [p.clone()]);
    assert!(
        bob.stage(&proof(&bob, &p, 1), None, &bind(BOB, &p, 8))
            .is_err()
    );
    let replacement = reg.attach(ALICE, session())?;
    assert!(reg.lookup(NET, &p).is_err());
    assert!(replacement.snapshot()? == [b.clone()]);
    assert!(replacement.reconcile(&[status(&b)])?.is_empty());
    assert_eq!(reg.lookup(NET, &p)?, Some(ALICE));
    assert!(replacement.verify(&verified, &b).is_err());
    Ok(())
}

#[test]
fn only_one_of_two_accounts_can_reserve_the_same_peer_or_credential() {
    for same_node in [true, false] {
        let (_dir, reg) = fixture();
        let alice = connect(&reg, ALICE);
        let bob = connect(&reg, BOB);
        let barrier = Barrier::new(2);
        let attempt = |owner: &Channel, peer: Monitor, digest| {
            let b = bind(owner.enrollment, &peer, digest);
            let p = proof(owner, &peer, 1);
            barrier.wait();
            owner.stage(&p, None, &b).is_ok()
        };
        std::thread::scope(|scope| {
            let a = scope.spawn(|| attempt(&alice, monitor(1), 1));
            let b = scope.spawn(|| {
                if same_node {
                    attempt(&bob, monitor(1), 2)
                } else {
                    attempt(&bob, monitor(2), 1)
                }
            });
            assert_ne!(a.join().unwrap(), b.join().unwrap());
        });
        assert_eq!(
            alice.snapshot().unwrap().len() + bob.snapshot().unwrap().len(),
            1
        );
        assert!(reg.monitors().unwrap().is_empty());
    }
}

#[test]
fn only_an_exact_suspended_binding_can_be_replaced_or_removed() -> Result<()> {
    let (_dir, reg) = fixture();
    let alice = connect(&reg, ALICE);
    let bob = connect(&reg, BOB);
    let p = monitor(1);
    let q = monitor(2);
    let proof_a = proof(&alice, &p, 1);
    let proof_b = proof(&bob, &q, 1);
    let first = activate(&alice, &p, 1);
    let next = bind(ALICE, &p, 2);
    assert!(alice.unbind(&first).is_err());
    assert!(alice.stage(&proof_a, Some(&first), &next).is_err());
    alice.suspend(&first)?;
    assert!(reg.lookup(NET, &p).is_err());
    assert!(bob.stage(&proof_b, None, &bind(BOB, &q, 1)).is_err());
    assert!(alice.stage(&proof_a, Some(&next), &first).is_err());
    assert!(alice.stage(&proof_a, None, &next).is_err());
    assert!(alice.stage(&proof_a, Some(&first), &first).is_err());
    alice.stage(&proof_a, Some(&first), &next)?;
    assert!(bob.stage(&proof_b, None, &bind(BOB, &q, 2)).is_err());
    alice.activate(&proof_a, &next)?;
    assert!(alice.suspend(&first).is_err());
    assert!(alice.unbind(&first).is_err());
    assert_eq!(reg.lookup(NET, &p)?, Some(ALICE));
    alice.suspend(&next)?;
    alice.unbind(&next)?;
    assert_eq!(reg.lookup(NET, &p)?, None);
    assert!(bob.stage(&proof_b, None, &bind(BOB, &q, 1)).is_err());
    assert!(bob.stage(&proof_b, None, &bind(BOB, &q, 2)).is_err());
    activate(&bob, &p, 3);
    assert!(alice.unbind(&next).is_err());
    assert_eq!(reg.lookup(NET, &p)?, Some(BOB));
    Ok(())
}

#[test]
fn monitor_restore_is_explicit_and_never_restores_a_session() -> Result<()> {
    let (dir, reg) = fixture();
    let agent = connect(&reg, ALICE);
    let p = monitor(1);
    let first = activate(&agent, &p, 1);
    let q = monitor(2);
    let second = activate(&agent, &q, 2);
    drop(agent);
    assert!(reg.monitors()? == [p.clone(), q.clone()]);
    reg.shutdown()?;
    assert_eq!(reg.monitoring(), Monitoring::Stopped);
    drop(reg);
    let reg = Registry::open(dir.path(), policy())?;
    assert_eq!(reg.monitoring(), Monitoring::Restore);
    assert!(reg.attach(ALICE, session()).is_err());
    assert!(reg.restore_monitors(&[]).is_err());
    assert!(reg.restore_monitors(&[p.clone(), p.clone()]).is_err());
    assert!(reg.restore_monitors(&[p.clone(), monitor(3)]).is_err());
    assert!(reg.reconcile_gap(&[p.clone(), q.clone()]).is_err());
    reg.restore_monitors(&[q.clone(), p.clone()])?;
    assert!(reg.lookup(NET, &p).is_err());
    let agent = reg.attach(ALICE, session())?;
    assert!(agent.snapshot()? == [first.clone(), second.clone()]);
    assert!(reg.lookup(NET, &p).is_err());
    agent.reconcile(&[status(&first), status(&second)])?;
    assert_eq!(reg.lookup(NET, &p)?, Some(ALICE));
    reg.interrupt()?;
    assert!(agent.snapshot().is_err());
    assert!(reg.shutdown().is_err());
    assert!(reg.restore_monitors(&[p.clone(), q.clone()]).is_err());
    reg.reconcile_gap(&[p.clone(), q.clone()])?;
    assert!(reg.lookup(NET, &p).is_err());
    let fresh = reg.attach(ALICE, session())?;
    fresh.reconcile(&[status(&first), status(&second)])?;
    assert!(agent.snapshot().is_err());
    assert_eq!(reg.lookup(NET, &p)?, Some(ALICE));
    Ok(())
}

#[test]
fn identity_loss_retires_offline_authority_and_transport_loss_cancels_only_pending() -> Result<()> {
    let (_dir, reg) = fixture();
    let alice = connect(&reg, ALICE);
    let p = monitor(1);
    let b = bind(ALICE, &p, 1);
    let first = proof(&alice, &p, 1);
    alice.stage(&first, None, &b)?;
    reg.transport_lost(&p, NonZeroU64::new(1).unwrap())?;
    assert!(alice.activate(&first, &b).is_err());
    assert!(reg.lookup(NET, &p).is_err());
    alice.suspend(&b)?;
    let fresh = proof(&alice, &p, 2);
    let next = bind(ALICE, &p, 2);
    alice.stage(&fresh, Some(&b), &next)?;
    reg.transport_lost(&p, NonZeroU64::new(1).unwrap())?;
    alice.activate(&fresh, &next)?;
    reg.transport_lost(&p, NonZeroU64::new(2).unwrap())?;
    assert!(alice.verify(&proof(&alice, &p, 3), &next)? == next);
    drop(alice);
    assert!(
        reg.identity_lost(&Monitor {
            user: monitor(2).user,
            ..p.clone()
        })
        .is_err()
    );
    assert!(reg.monitors()? == [p.clone()]);
    assert!(reg.identity_lost(&p)? == Some(next.clone()));
    assert!(reg.monitors()?.is_empty());
    let alice = reg.attach(ALICE, session())?;
    assert!(alice.reconcile(&[status(&next)])? == [next.clone()]);
    assert!(alice.activate(&proof(&alice, &p, 4), &next).is_err());
    assert!(reg.lookup(NET, &p).is_err());
    assert!(alice.snapshot()? == [next]);
    Ok(())
}

#[test]
fn uncertain_local_counter_or_removal_never_promotes_a_closed_binding() -> Result<()> {
    let (_dir, reg) = fixture();
    let alice = connect(&reg, ALICE);
    let p = monitor(1);
    let q = monitor(2);
    let b = activate(&alice, &p, 1);
    let good = activate(&alice, &q, 2);
    let mut staged = status(&b);
    staged.active = false;
    assert!(alice.reconcile(&[staged, status(&good)])? == [b.clone()]);
    assert!(reg.lookup(NET, &p).is_err());
    assert_eq!(reg.lookup(NET, &q)?, Some(ALICE));
    drop(alice);
    let alice = reg.attach(ALICE, session())?;
    assert!(alice.reconcile(&[status(&b), status(&good)])? == [b.clone()]);
    assert!(reg.lookup(NET, &p).is_err());
    assert!(alice.reconcile(&[status(&bind(BOB, &p, 1))]).is_err());
    assert!(reg.lookup(NET, &q).is_err());
    assert!(alice.reconcile(&[status(&good)])? == [b.clone()]);
    alice.unbind(&b)?;
    assert_eq!(reg.lookup(NET, &q)?, Some(ALICE));
    assert!(alice.reconcile(&[status(&good), status(&b)]).is_err());
    assert!(reg.lookup(NET, &q).is_err());
    Ok(())
}

#[test]
fn disabling_or_replacing_the_enrollment_requires_fresh_pairing() -> Result<()> {
    let (dir, reg) = fixture();
    let alice = connect(&reg, ALICE);
    let bob = connect(&reg, BOB);
    let p = monitor(1);
    let q = monitor(2);
    let b = activate(&alice, &p, 1);
    let good = activate(&bob, &q, 2);
    let mut disabled = policy();
    disabled.grants.remove(&ALICE);
    disabled.revision += 1;
    reg.sync_policy(disabled.clone())?;
    assert!(alice.snapshot().is_err());
    assert!(reg.attach(ALICE, session()).is_err());
    assert!(reg.lookup(NET, &p).is_err());
    assert!(reg.monitors()? == [q.clone()]);
    assert!(bob.snapshot()? == [good.clone()]);
    assert_eq!(reg.lookup(NET, &q)?, Some(BOB));
    assert!(
        bob.stage(&proof(&bob, &p, 1), None, &bind(BOB, &p, 3))
            .is_err()
    );
    reg.shutdown()?;
    drop(reg);
    assert!(Registry::open(dir.path(), policy()).is_err());
    let mut enabled = policy();
    enabled.revision = disabled.revision + 1;
    let reg = Registry::open(dir.path(), enabled.clone())?;
    reg.restore_monitors(std::slice::from_ref(&q))?;
    let restored_bob = reg.attach(BOB, session())?;
    assert!(restored_bob.reconcile(&[status(&good)])?.is_empty());
    let alice = reg.attach(ALICE, session())?;
    assert!(alice.reconcile(&[status(&b)])? == [b.clone()]);
    assert!(reg.lookup(NET, &p).is_err());
    disabled.revision = enabled.revision + 1;
    let replacement = Uuid::new_v4();
    disabled.enrollments.remove(&ALICE);
    disabled.enrollments.insert(replacement);
    disabled.grants.insert(replacement, Uuid::new_v4());
    reg.sync_policy(disabled)?;
    let new = connect(&reg, replacement);
    assert!(new.snapshot()?.is_empty());
    assert!(new.suspend(&b).is_err());
    assert_eq!(reg.lookup(NET, &p)?, None);
    assert_eq!(reg.lookup(NET, &q)?, Some(BOB));
    assert!(
        new.stage(&proof(&new, &p, 1), None, &bind(replacement, &p, 1))
            .is_err()
    );
    activate(&new, &p, 3);
    assert_eq!(reg.lookup(NET, &p)?, Some(replacement));
    Ok(())
}

#[test]
fn cold_open_after_replacement_releases_only_retired_peers_and_never_their_credentials()
-> Result<()> {
    let (dir, reg) = fixture();
    let alice = connect(&reg, ALICE);
    let bob = connect(&reg, BOB);
    let p = monitor(1);
    let q = monitor(2);
    let old = activate(&alice, &p, 1);
    let retained = activate(&bob, &q, 2);
    reg.shutdown()?;
    drop(reg);

    // The device missed the disable, replacement and fresh authorization.
    let mut next = policy();
    let replacement = Uuid::new_v4();
    next.revision += 3;
    next.enrollments.remove(&ALICE);
    next.enrollments.insert(replacement);
    next.grants.remove(&ALICE);
    next.grants.insert(replacement, Uuid::new_v4());
    let reg = Registry::open(dir.path(), next)?;
    assert!(reg.monitors()? == [q.clone()]);
    reg.restore_monitors(std::slice::from_ref(&q))?;
    assert_eq!(reg.lookup(NET, &p)?, None);
    assert!(reg.attach(ALICE, session()).is_err());
    assert!(reg.lookup(NET, &q).is_err());
    let bob = reg.attach(BOB, session())?;
    assert!(bob.reconcile(&[status(&retained)])?.is_empty());
    let successor = connect(&reg, replacement);
    let proof = proof(&successor, &p, 2);
    assert!(successor.stage(&proof, None, &old).is_err());
    assert!(
        successor
            .stage(&proof, None, &bind(replacement, &p, 1))
            .is_err()
    );
    activate(&successor, &p, 3);
    assert_eq!(reg.lookup(NET, &p)?, Some(replacement));
    assert_eq!(reg.lookup(NET, &q)?, Some(BOB));
    Ok(())
}

#[test]
fn abrupt_exit_after_reservation_preserves_active_and_unconfirmed_owners() -> Result<()> {
    const CHILD: &str = "PARCELA_TEST_DISPATCH_RESERVATION";
    let p = monitor(1);
    let q = monitor(2);
    let first = bind(ALICE, &p, 1);
    let pending = bind(ALICE, &q, 2);
    if std::env::var_os(CHILD).is_some() {
        let registry = Registry::open(&std::env::current_dir()?, policy())?;
        registry.restore_monitors(std::slice::from_ref(&p))?;
        let agent = registry.attach(ALICE, session())?;
        agent.reconcile(&[status(&first)])?;
        agent.stage(&proof(&agent, &q, 1), None, &pending)?;
        // Quit between the SQLite commit and the account's acknowledgement.
        // No Rust destructors or coordinator shutdown can run.
        std::process::exit(71);
    }

    let (dir, reg) = fixture();
    let agent = connect(&reg, ALICE);
    activate(&agent, &p, 1);
    reg.shutdown()?;
    drop(reg);
    let child = Command::new(std::env::current_exe()?)
        .arg("--exact")
        .arg(std::thread::current().name().unwrap())
        .current_dir(dir.path())
        .env_clear()
        .env(CHILD, "1")
        .env("PARCELA_NO_TRUST", "1")
        .env("HOME", dir.path())
        .output()?;
    assert_eq!(
        child.status.code(),
        Some(71),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );

    let reg = Registry::open(dir.path(), policy())?;
    assert_eq!(reg.monitoring(), Monitoring::Interrupted);
    assert!(reg.monitors()? == [p.clone()]);
    assert!(reg.restore_monitors(std::slice::from_ref(&p)).is_err());
    assert!(reg.reconcile_gap(&[]).is_err());
    assert!(reg.attach(ALICE, session()).is_err());
    reg.reconcile_gap(std::slice::from_ref(&p))?;
    let alice = reg.attach(ALICE, session())?;
    assert!(alice.snapshot()? == [first.clone(), pending.clone()]);
    // Even an active local record cannot promote the interrupted reservation.
    assert!(alice.reconcile(&[status(&first), status(&pending)])? == [pending.clone()]);
    assert!(reg.lookup(NET, &q).is_err());
    assert_eq!(reg.lookup(NET, &p)?, Some(ALICE));
    assert!(alice.activate(&proof(&alice, &q, 1), &pending).is_err());
    let bob = connect(&reg, BOB);
    assert!(
        bob.stage(&proof(&bob, &q, 1), None, &bind(BOB, &q, 3))
            .is_err()
    );
    alice.suspend(&pending)?;
    alice.unbind(&pending)?;
    activate(&bob, &q, 3);
    Ok(())
}

#[test]
fn failed_sqlite_activation_disables_dispatch_and_keeps_the_reservation() -> Result<()> {
    let (dir, reg) = fixture();
    let alice = connect(&reg, ALICE);
    let p = monitor(1);
    let b = bind(ALICE, &p, 1);
    let verified = proof(&alice, &p, 1);
    alice.stage(&verified, None, &b)?;
    // Inject a failure inside the isolated database, without changing the
    // real edge's runtime or relying on a real disk fault.
    let fault = rusqlite::Connection::open(dir.path().join("dispatch.sqlite3"))?;
    fault.execute_batch(
        "CREATE TRIGGER stop_activation BEFORE UPDATE ON bindings
        WHEN NEW.phase='active' BEGIN SELECT RAISE(ABORT,'test'); END;",
    )?;
    assert!(alice.activate(&verified, &b).is_err());
    assert_eq!(reg.monitoring(), Monitoring::Stopped);
    assert!(reg.shutdown().is_err());
    assert!(reg.lookup(NET, &p).is_err());
    fault.execute_batch("DROP TRIGGER stop_activation;")?;
    drop(fault);
    drop(reg);
    let reg = Registry::open(dir.path(), policy())?;
    reg.reconcile_gap(&[])?;
    let alice = reg.attach(ALICE, session())?;
    assert!(alice.snapshot()? == [b.clone()]);
    assert!(alice.reconcile(&[status(&b)])? == [b]);
    assert!(reg.lookup(NET, &p).is_err());
    Ok(())
}

#[test]
fn a_different_installation_device_or_unversioned_grant_cannot_open_the_registry() -> Result<()> {
    let mut disabled = machine();
    disabled.accounts[0].enabled = false;
    disabled.accounts[0].headless = false;
    assert!(Policy::new(&disabled, disabled.tailnet.as_ref().unwrap()).is_err());
    let mut invalid = machine().tailnet.unwrap();
    invalid.device.fqdn = "localhost".into();
    assert!(Policy::new(&machine(), &invalid).is_err());
    let mut local = machine();
    local.tailnet = None;
    assert!(Policy::new(&local, machine().tailnet.as_ref().unwrap()).is_err());
    let (dir, reg) = fixture();
    reg.shutdown()?;
    drop(reg);
    let mut changed = policy();
    changed.installation = Uuid::new_v4();
    assert!(Registry::open(dir.path(), changed).is_err());
    let mut changed = policy();
    changed.device = "other".into();
    assert!(Registry::open(dir.path(), changed).is_err());
    let mut changed = policy();
    changed.fqdn = "parcela-x.tailfixture.ts.net".into();
    assert!(Registry::open(dir.path(), changed).is_err());
    let mut changed = policy();
    changed.tailnet = "other".into();
    assert!(Registry::open(dir.path(), changed).is_err());
    let mut changed = policy();
    changed.grants.insert(ALICE, Uuid::new_v4());
    assert!(Registry::open(dir.path(), changed).is_err());
    let mut changed = policy();
    changed.grants.remove(&ALICE);
    assert!(Registry::open(dir.path(), changed.clone()).is_err());
    let reg = Registry::open(dir.path(), policy())?;
    assert!(reg.sync_policy(changed).is_err());
    assert_eq!(reg.monitoring(), Monitoring::Stopped);
    Ok(())
}

#[test]
fn private_single_writer_never_follows_links_or_repairs_missing_or_corrupt_data() -> Result<()> {
    let dir = directory();
    let state = dir.path();
    assert!(Registry::open(state, policy()).is_err());
    assert_eq!(fs::read_dir(state)?.count(), 0);
    let reg = Registry::initialize(state, policy())?;
    let db = state.join("dispatch.sqlite3");
    assert_eq!(db.metadata()?.mode() & 0o7777, 0o600);
    assert!(Registry::open(state, policy()).is_err());
    assert!(Registry::initialize(state, policy()).is_err());
    fs::set_permissions(&db, Permissions::from_mode(0o640))?;
    assert!(reg.monitors().is_err());
    assert_eq!(reg.monitoring(), Monitoring::Stopped);
    drop(reg);
    assert!(Registry::open(state, policy()).is_err());
    fs::set_permissions(&db, Permissions::from_mode(0o600))?;
    fs::set_permissions(state, Permissions::from_mode(0o750))?;
    assert!(Registry::open(state, policy()).is_err());
    fs::set_permissions(state, Permissions::from_mode(0o700))?;
    let other = directory();
    let outside = other.path().join("extra");
    fs::hard_link(&db, &outside)?;
    assert!(Registry::open(state, policy()).is_err());
    fs::remove_file(&outside)?;
    symlink(state, &outside)?;
    assert!(Registry::open(&outside, policy()).is_err());
    fs::remove_file(&outside)?;
    let journal = state.join("dispatch.sqlite3-journal");
    symlink(&db, &journal)?;
    assert!(Registry::open(state, policy()).is_err());
    fs::remove_file(&journal)?;
    fs::rename(&db, &outside)?;
    symlink(&outside, &db)?;
    assert!(Registry::open(state, policy()).is_err());
    fs::remove_file(&db)?;
    fs::rename(&outside, &db)?;
    fs::write(&db, b"corrupt")?;
    assert!(Registry::open(state, policy()).is_err());
    assert!(Registry::initialize(state, policy()).is_err());
    assert_eq!(fs::read(&db)?, b"corrupt");
    Ok(())
}

#[test]
fn the_device_limit_and_untrusted_inventory_are_scoped_to_one_account() -> Result<()> {
    let (_dir, reg) = fixture();
    let alice = connect(&reg, ALICE);
    let bob = connect(&reg, BOB);
    let p = monitor(40);
    let good = activate(&bob, &p, 40);
    for index in 0..MAX_DEVICES {
        let m = monitor(index as u64);
        alice.stage(&proof(&alice, &m, 1), None, &bind(ALICE, &m, index as u8))?;
    }
    let extra = monitor(42);
    assert!(
        alice
            .stage(&proof(&alice, &extra, 1), None, &bind(ALICE, &extra, 42))
            .is_err()
    );
    assert_eq!(alice.snapshot()?.len(), MAX_DEVICES);
    let mut staged = status(&bind(ALICE, &monitor(0), 0));
    staged.active = false;
    staged.replacing = Some(good.clone());
    assert!(alice.reconcile(&[staged]).is_err());
    assert!(alice.reconcile(&[status(&good)]).is_err());
    assert!(
        alice
            .reconcile(&[
                status(&bind(ALICE, &monitor(0), 1)),
                status(&bind(ALICE, &monitor(1), 1))
            ])
            .is_err()
    );
    assert_eq!(reg.lookup(NET, &p)?, Some(BOB));
    activate(&bob, &extra, 42);
    Ok(())
}

#[test]
fn abandoned_replacement_detaches_only_an_exact_reviewed_digest() -> Result<()> {
    let (_directory, registry) = fixture();
    let account = connect(&registry, ALICE);
    let peer = monitor(1);
    let existing = activate(&account, &peer, 1);
    let proposed = bind(ALICE, &peer, 2);
    let stale = bind(ALICE, &peer, 3);

    assert!(account.detach(&proposed, Some(&stale)).is_err());
    assert_eq!(registry.lookup(NET, &peer)?, Some(ALICE));
    let staged = Status {
        binding: proposed.clone(),
        active: false,
        replacing: Some(existing.clone()),
    };
    assert!(account.reconcile(&[staged])? == [proposed.clone()]);
    assert!(registry.lookup(NET, &peer).is_err());
    assert!(account.detach(&proposed, Some(&existing))? == Some(peer.clone()));
    assert_eq!(registry.lookup(NET, &peer)?, None);
    assert!(account.detach(&proposed, Some(&existing))?.is_none());
    Ok(())
}

#[test]
fn interrupted_replacement_retires_both_digests_and_blocks_the_peer_until_deletion() -> Result<()> {
    let (dir, reg) = fixture();
    let alice = connect(&reg, ALICE);
    let p = monitor(1);
    let old = activate(&alice, &p, 1);
    let candidate = bind(ALICE, &p, 2);
    alice.suspend(&old)?;
    alice.stage(&proof(&alice, &p, 1), Some(&old), &candidate)?;
    reg.shutdown()?;
    drop(reg);
    let reg = Registry::open(dir.path(), policy())?;
    reg.restore_monitors(&[])?;
    let alice = reg.attach(ALICE, session())?;
    let bob = connect(&reg, BOB);
    let staged = Status {
        binding: candidate.clone(),
        active: false,
        replacing: Some(old.clone()),
    };
    assert!(alice.reconcile(&[staged])? == [candidate.clone()]);
    assert!(alice.suspend(&old).is_err());
    assert!(reg.lookup(NET, &p).is_err());
    for digest in [1, 2] {
        let q = monitor(2);
        assert!(
            bob.stage(&proof(&bob, &q, 1), None, &bind(BOB, &q, digest))
                .is_err()
        );
    }
    alice.suspend(&candidate)?;
    assert!(alice.unbind(&old).is_err());
    alice.unbind(&candidate)?;
    assert_eq!(reg.lookup(NET, &p)?, None);
    Ok(())
}

fn regranted() -> Policy {
    let mut changed = policy();
    // The edge missed the intervening revision that disabled Alice.
    changed.revision += 2;
    changed.grants.insert(ALICE, Uuid::new_v4());
    changed
}

#[test]
fn missed_withdrawal_suspends_old_pairings_before_clean_or_interrupted_restore() -> Result<()> {
    for clean in [false, true] {
        let (dir, reg) = fixture();
        let alice = connect(&reg, ALICE);
        let bob = connect(&reg, BOB);
        let p = monitor(1);
        let q = monitor(2);
        let old = activate(&alice, &p, 1);
        let good = activate(&bob, &q, 2);
        if clean {
            reg.shutdown()?;
        }
        drop(reg);

        let next = regranted();
        let reg = Registry::open(dir.path(), next.clone())?;
        assert_eq!(
            reg.monitoring(),
            if clean {
                Monitoring::Restore
            } else {
                Monitoring::Interrupted
            }
        );
        assert!(reg.monitors()? == [q.clone()]);
        // Another interruption before monitoring starts cannot restore a
        // previously suspended slot, even at the identical policy revision.
        drop(reg);
        let reg = Registry::open(dir.path(), next)?;
        assert!(reg.reconcile_gap(&[p.clone(), q.clone()]).is_err());
        reg.reconcile_gap(std::slice::from_ref(&q))?;
        let bob = reg.attach(BOB, session())?;
        assert!(bob.reconcile(&[status(&good)])?.is_empty());
        assert_eq!(reg.lookup(NET, &q)?, Some(BOB));
        let alice = reg.attach(ALICE, session())?;
        assert!(alice.reconcile(&[status(&old)])? == [old.clone()]);
        let fresh = proof(&alice, &p, 2);
        assert!(reg.lookup(NET, &p).is_err());
        assert!(alice.verify(&fresh, &old).is_err());
        assert!(alice.stage(&fresh, Some(&old), &old).is_err());
        let new = bind(ALICE, &p, 3);
        alice.stage(&fresh, Some(&old), &new)?;
        alice.activate(&fresh, &new)?;
        assert_eq!(reg.lookup(NET, &p)?, Some(ALICE));
        assert!(alice.verify(&fresh, &old).is_err());
    }
    Ok(())
}

#[test]
fn a_live_regrant_invalidates_only_the_affected_channel_and_pending_approval() -> Result<()> {
    let (_dir, reg) = fixture();
    let alice = connect(&reg, ALICE);
    let bob = connect(&reg, BOB);
    let p = monitor(1);
    let q = monitor(2);
    let a = bind(ALICE, &p, 1);
    let b = bind(BOB, &q, 2);
    let pending = proof(&alice, &p, 1);
    let continuing = proof(&bob, &q, 1);
    alice.stage(&pending, None, &a)?;
    bob.stage(&continuing, None, &b)?;
    let mut unrelated = policy();
    unrelated.revision += 1;
    reg.sync_policy(unrelated)?;
    assert!(alice.snapshot()? == [a.clone()]);
    reg.sync_policy(regranted())?;
    assert!(alice.activate(&pending, &a).is_err());
    assert!(alice.snapshot().is_err());
    bob.activate(&continuing, &b)?;
    assert_eq!(reg.lookup(NET, &q)?, Some(BOB));
    let alice = reg.attach(ALICE, session())?;
    assert!(alice.reconcile(&[status(&a)])? == [a.clone()]);
    assert!(alice.activate(&proof(&alice, &p, 2), &a).is_err());
    assert!(reg.lookup(NET, &p).is_err());
    Ok(())
}

#[test]
fn failed_grant_commit_is_retried_before_dispatch_reopens() -> Result<()> {
    let (dir, reg) = fixture();
    let alice = connect(&reg, ALICE);
    let peer = monitor(1);
    let binding = activate(&alice, &peer, 1);
    let next = regranted();
    let fault = rusqlite::Connection::open(dir.path().join("dispatch.sqlite3"))?;
    fault.execute_batch(
        "CREATE TRIGGER fail_grant BEFORE UPDATE OF grants ON machine
        BEGIN SELECT RAISE(ABORT,'test'); END;",
    )?;
    assert!(reg.sync_policy(next.clone()).is_err());
    assert_eq!(reg.monitoring(), Monitoring::Stopped);
    assert!(reg.lookup(NET, &peer).is_err());
    assert_eq!(
        fault.query_row("SELECT phase FROM bindings", [], |row| row
            .get::<_, String>(0))?,
        "active"
    );
    fault.execute_batch("DROP TRIGGER fail_grant;")?;
    drop(fault);
    drop(reg);
    let reg = Registry::open(dir.path(), next)?;
    assert!(reg.monitors()?.is_empty());
    reg.reconcile_gap(&[])?;
    let alice = reg.attach(ALICE, session())?;
    assert!(alice.reconcile(&[status(&binding)])? == [binding]);
    assert!(reg.lookup(NET, &peer).is_err());
    Ok(())
}

#[test]
fn a_lost_detach_reply_or_local_only_approval_keeps_other_devices_usable() -> Result<()> {
    let (_dir, reg) = fixture();
    let alice = connect(&reg, ALICE);
    let first = monitor(1);
    let second = monitor(2);
    let retired = activate(&alice, &first, 1);
    let survivor = activate(&alice, &second, 2);
    let inactive = || Status {
        active: false,
        ..status(&retired)
    };
    // Local write reached disk but Detach never reached the edge.
    drop(alice);
    let alice = reg.attach(ALICE, session())?;
    assert!(alice.reconcile(&[inactive(), status(&survivor)])? == vec![retired.clone()]);
    assert!(reg.lookup(NET, &first).is_err());
    assert_eq!(reg.lookup(NET, &second)?, Some(ALICE));
    assert!(alice.detach(&retired, None)? == Some(first.clone()));
    // The account died after the edge commit, before local deletion.
    drop(alice);
    let alice = reg.attach(ALICE, session())?;
    assert!(
        alice
            .reconcile(&[inactive(), status(&survivor)])?
            .is_empty()
    );
    assert!(alice.detach(&retired, None)?.is_none());
    assert!(alice.detach(&bind(ALICE, &monitor(3), 3), None)?.is_none());
    assert_eq!(reg.lookup(NET, &second)?, Some(ALICE));
    // Reassignment and stale callers cannot affect one another.
    let bob = connect(&reg, BOB);
    let next = activate(&bob, &first, 4);
    assert!(alice.detach(&retired, None)?.is_none());
    assert!(alice.detach(&next, None).is_err());
    assert!(bob.detach(&bind(BOB, &first, 1), None).is_err());
    assert_eq!(reg.lookup(NET, &first)?, Some(BOB));
    Ok(())
}
