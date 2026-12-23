//! launchd owns the exact TCP pairs from boot. Before committing a policy,
//! require the designated edge process to prove it has activated all
//! descriptors. No account proof or signing key crosses this channel.
pub(super) mod identities;
mod launchd;
mod sockets;
mod upgrade;
pub(super) use upgrade::Upgrade;

use super::{
    activation,
    files::{self, Documents, Links},
};
use crate::machine::{
    edge, ipc,
    policy::{self, EDGE_SOCKET, EXECUTABLE, ISSUER_SOCKET, Machine, read_admin},
};
use anyhow::{Context, Result, ensure};
use launchd::{EDGE_JOB, ISSUER_JOB, bootstrap, plist};
pub(super) use launchd::{JOBS, Jobs, check_host, documents, snapshot, verify_unit_paths};
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use tokio::{
    runtime::Builder,
    time::{timeout, timeout_at},
};
use uuid::Uuid;

const SWITCH: &str = "/private/var/db/parcela/switching";
const WAIT: Duration = Duration::from_secs(15);

pub(super) fn links(_machine: &Machine) -> Links {
    Links::from([(files::LINK.to_owned(), EXECUTABLE.to_owned())])
}

pub(super) fn prepare_paths() -> Result<()> {
    verify_unit_paths()
}

fn pending() -> Result<Option<Machine>> {
    let path = Path::new(SWITCH);
    let Some(meta) = files::inspect(path)? else {
        return Ok(None);
    };
    ensure!(meta.mode() & 0o7777 == 0o644, "invalid handover marker");
    // The installer can finish publishing between inspect and open.
    // The edge will still require the exact committed machine below.
    let text = match read_admin(path) {
        Err(_) if files::inspect(path)?.is_none() => return Ok(None),
        result => result?,
    };
    let candidate = Machine::parse(&text)?;
    candidate
        .service_ids
        .verify(candidate.edge_uid, candidate.issuer_uid)?;
    Ok(Some(candidate))
}

pub(super) fn switching(machine: &Machine) -> Result<bool> {
    let Some(candidate) = pending()? else {
        return Ok(false);
    };
    ensure!(&candidate == machine, "unrecognized listener handover");
    Ok(true)
}

pub(crate) fn edge_policy() -> Result<Machine> {
    match pending()? {
        Some(machine) => Ok(machine),
        None => Machine::load(),
    }
}

fn claim_socket() -> PathBuf {
    Path::new(EDGE_SOCKET).with_extension("claim")
}

/// The role lock and both verified descriptors are live. Wait for the
/// administrator to publish exactly the staged policy before the first accept.
pub(crate) async fn wait_for_policy(machine: &Machine) -> Result<()> {
    if switching(machine)? {
        let listener = ipc::bind(&claim_socket(), 0o600).await?;
        let digest = policy::digest(&serde_json::to_vec(machine)?);
        while switching(machine)? {
            let Ok(result) = timeout(Duration::from_millis(100), listener.accept()).await else {
                continue;
            };
            let (mut peer, _) = result?;
            if ipc::check(&peer, 0).is_err() {
                continue;
            }
            let _ = timeout(Duration::from_millis(500), async {
                let challenge: Uuid = ipc::read(&mut peer).await?;
                ipc::send(&mut peer, &(challenge, &digest)).await
            })
            .await;
        }
    }
    ensure!(
        Machine::load()? == *machine,
        "listener policy changed during launch"
    );
    Ok(())
}

async fn claim(machine: &Machine, pid: i32) -> Result<()> {
    timeout(Duration::from_millis(600), async {
        let mut stream = ipc::connect(&claim_socket(), machine.edge_uid).await?;
        ensure!(ipc::peer(&stream)?.pid == pid, "unexpected edge process");
        let challenge = Uuid::new_v4();
        ipc::send(&mut stream, &challenge).await?;
        let (reply, digest): (Uuid, String) = ipc::read(&mut stream).await?;
        ensure!(
            reply == challenge && digest == policy::digest(&serde_json::to_vec(machine)?),
            "invalid launchd reservation confirmation"
        );
        Ok(())
    })
    .await?
}

fn wait<F: Future<Output = Result<()>>>(mut verify: impl FnMut(Jobs) -> F) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    let retry = Duration::from_millis(125);
    let runtime = Builder::new_current_thread().enable_all().build()?;
    loop {
        // Both print requests and the IPC probe share one budget across retries.
        let jobs = Jobs::load_until(true, deadline)?;
        let result = runtime.block_on(async { timeout_at(deadline.into(), verify(jobs)).await })?;
        let Err(error) = result else {
            ensure!(
                Instant::now() < deadline,
                "launchd readiness deadline expired"
            );
            return Ok(());
        };
        // Preserve the last failed service check when there is no time
        // for another pair of launchctl queries and an IPC exchange.
        if deadline.saturating_duration_since(Instant::now()) <= retry + Duration::from_millis(600)
        {
            return Err(error);
        }
        thread::sleep(retry);
    }
}

fn pair(machine: &Machine, jobs: &Jobs) -> Result<()> {
    ensure!(
        activation::reserved(jobs, machine.local, &[machine.local])?,
        "launchd did not reserve all exact loopback addresses"
    );
    Ok(())
}

/// A kickstart reuses launchd's in-memory job. Changed edge templates must
/// go through the same checked bootout/bootstrap as a port reassignment.
pub(super) fn same_listener(older: &Documents, newer: &Documents) -> bool {
    let path = plist(EDGE_JOB);
    older
        .get(&path)
        .is_some_and(|value| Some(value) == newer.get(&path))
}

fn wait_for_claim(machine: &Machine) -> Result<()> {
    wait(|jobs| async move {
        pair(machine, &jobs)?;
        claim(machine, jobs.require_pid(EDGE_JOB)?).await
    })
    .context("edge did not confirm all launchd sockets; machine policy has not been published")
}

pub(super) fn reserve(
    machine: &Machine,
    jobs: &Jobs,
    upgrade: Option<Upgrade<'_>>,
    artifact: &mut files::Artifact,
) -> Result<()> {
    if !switching(machine)? {
        files::write(
            Path::new(SWITCH),
            &serde_json::to_string_pretty(machine)?,
            0o644,
            0,
        )?;
    }
    jobs.stop(EDGE_JOB)?;
    if let Some(upgrade) = upgrade {
        upgrade.stage(artifact)?;
    }
    let path = plist(EDGE_JOB);
    let docs = documents(machine);
    files::write(Path::new(&path), &docs[&path], 0o644, 0)?;
    verify_unit_paths()?;
    for port in machine.local.ports() {
        ensure!(
            !sockets::reserved(port, false)?,
            "requested TCP port {port} is occupied"
        );
    }
    bootstrap(EDGE_JOB)?;
    // A matching kernel table alone cannot prove that launchd transferred
    // every descriptor to our process. Keep rollback available until it does.
    wait_for_claim(machine)
}

pub(super) fn before_policy(
    machine: &Machine,
    rotate: bool,
    upgrade: bool,
    _: bool,
) -> Result<bool> {
    let jobs = Jobs::load(true)?;
    if switching(machine)? {
        jobs.start(EDGE_JOB, false)?;
        wait_for_claim(machine)?;
    }
    if rotate && !upgrade {
        jobs.start(ISSUER_JOB, true)?;
        wait(|jobs| async move {
            let expected = jobs.require_pid(ISSUER_JOB)?;
            let socket = ipc::connect(Path::new(ISSUER_SOCKET), machine.issuer_uid).await?;
            ensure!(
                ipc::peer(&socket)?.pid == expected,
                "issuer socket is stale"
            );
            Ok(())
        })?;
    }
    Ok(upgrade)
}

fn wait_ready(machine: &Machine) -> Result<()> {
    wait(|jobs| async move {
        for label in JOBS {
            jobs.require_pid(label)?;
        }
        ensure!(jobs.ready(machine), "launchd jobs are not ready");
        pair(machine, &jobs)?;
        edge::confirm_async(machine).await
    })
    .context("inspect org.parcela.edge and org.parcela.issuer, then rerun install")
}

pub(super) fn activate(machine: &Machine, restart: bool, _: bool) -> Result<()> {
    let staged = switching(machine)?;
    if staged {
        files::remove(Path::new(SWITCH))?;
    }
    let jobs = Jobs::load(true)?;
    if restart {
        jobs.stop(ISSUER_JOB)?;
        bootstrap(ISSUER_JOB)?;
    } else {
        jobs.start(ISSUER_JOB, false)?;
    }
    jobs.start(EDGE_JOB, restart && !staged)?;
    wait_ready(machine)
}

pub(super) fn rollback(
    machine: &Machine,
    previous: Option<&Machine>,
    backup: &Documents,
    upgrade: Option<Upgrade<'_>>,
) -> Result<()> {
    let current = snapshot()?;
    let path = plist(EDGE_JOB);
    let staged = switching(machine)?;
    if staged {
        verify_unit_paths()?;
        let candidate = documents(machine);
        for (path, contents) in &current {
            ensure!(
                backup.get(path) == Some(contents) || candidate.get(path) == Some(contents),
                "unexpected job during rollback at {path}"
            );
        }
        Jobs::load(true)?.stop(EDGE_JOB)?;
    } else {
        ensure!(current == *backup, "missing launchd handover marker");
    }
    if let Some(upgrade) = upgrade {
        upgrade.rollback()?;
    }
    if staged {
        if let Some(data) = backup.get(&path) {
            files::write(Path::new(&path), data, 0o644, 0)?;
        } else {
            files::remove(Path::new(&path))?;
        }
        ensure!(snapshot()? == *backup, "launchd rollback incomplete");
        files::remove(Path::new(SWITCH))?;
    }
    // A crash after removing the handover marker must still restore the
    // previous job. Never bootstrap a job absent from the verified backup.
    if let Some(previous) = previous
        && backup.contains_key(&path)
    {
        ensure!(
            Machine::load()? == *previous,
            "previous policy changed during handover"
        );
        let jobs = Jobs::load(true)?;
        if upgrade.is_some() && backup.contains_key(&plist(ISSUER_JOB)) {
            // It could have restarted onto the candidate while the original
            // edge was stopped. Make the running pair match the restored image.
            jobs.start(ISSUER_JOB, true)?;
        }
        jobs.start(EDGE_JOB, false)?;
        wait_ready(previous)?;
    }
    Ok(())
}

pub(super) fn stop(jobs: &Jobs) -> Result<()> {
    for label in JOBS {
        jobs.stop(label)?;
    }
    Ok(())
}

pub(super) fn removed() -> Result<()> {
    Jobs::load(false)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{Install, journal::Journal, plan::Request};
    use super::*;
    use crate::machine::policy::{POLICY, STATE, admin_directory};

    #[test]
    fn an_edge_template_change_requires_a_fresh_socket_handover() {
        let mut before = Documents::from([(plist(EDGE_JOB), "v1".into())]);
        let mut after = before.clone();
        after.insert(plist(ISSUER_JOB), "issuer-v2".into());
        assert!(same_listener(&before, &after));
        after.insert(plist(EDGE_JOB), "v2".into());
        assert!(!same_listener(&before, &after));
        before.clear();
        assert!(!same_listener(&before, &after));
    }

    #[test]
    #[ignore = "read-only system directory and launchd availability check on a clean Mac"]
    fn verifies_installer_ancestors_and_rejects_unstaged_executable() -> Result<()> {
        check_host()?;
        for dir in [
            "/",
            "/Library/Application Support",
            "/private/var/db",
            "/System/Library/LaunchDaemons",
        ] {
            admin_directory(Path::new(dir))?;
        }
        for path in [STATE, POLICY, EXECUTABLE, files::LINK] {
            let _ = files::inspect(Path::new(path))?;
        }
        Jobs::load(false)?;
        assert!(files::Artifact::inspect().is_err());
        Ok(())
    }

    #[test]
    fn planning_rejects_a_changed_local_uuid_and_replaces_only_disabled_accounts() -> Result<()> {
        let mut ids = identities::Identities::load()?;
        let roles = identities::Roles {
            owner: Uuid::new_v4(),
            edge: 498,
            issuer: 497,
            principals: policy::ServiceIds::new(),
        };
        let login = String::from_utf8(
            std::process::Command::new("/usr/bin/id")
                .arg("-un")
                .output()?
                .stdout,
        )?
        .trim()
        .to_owned();
        let select = Install {
            account: vec![format!("{login}=test-local")],
            ..Install::default()
        };
        let request = Request::from_args(&select, None)?;
        let (machine, tokens) = request.apply(roles, &mut ids, None)?;
        let original = &machine.accounts[0];
        let proof = &tokens[&original.id];
        original.verify(proof)?;
        let mut recycled = machine.clone();
        recycled.accounts[0].os_uuid = Uuid::new_v4();
        assert!(recycled.accounts[0].verify(proof).is_err());
        assert!(request.apply(roles, &mut ids, Some(&recycled)).is_err());
        assert_eq!(request.apply(roles, &mut ids, Some(&machine))?.0, machine);
        let replace = Install {
            reenroll: select.account.clone(),
            ..Install::default()
        };
        let replace = Request::from_args(&replace, Some(&machine))?;
        assert!(replace.apply(roles, &mut ids, Some(&machine)).is_err());
        let disable = Install {
            disable: vec![login],
            ..Install::default()
        };
        let (off, _) =
            Request::from_args(&disable, Some(&machine))?.apply(roles, &mut ids, Some(&machine))?;
        assert!(off.accounts[0].verify(proof).is_err());
        let (fresh, _) = replace.apply(roles, &mut ids, Some(&off))?;
        let new = &fresh.accounts[0];
        assert_ne!(new.id, original.id);
        assert_ne!(new.state(), original.state());
        assert_ne!(new.approvals(), original.approvals());
        assert_ne!(new.runtime(), original.runtime());
        assert!(new.verify(proof).is_err());
        for name in [
            "cli.sock".to_owned(),
            "data.sock".to_owned(),
            format!("{}.sock", Uuid::new_v4().simple()),
        ] {
            let path = new.runtime().join(name);
            assert!(path.as_os_str().len() < 104, "Unix socket path too long");
        }
        let mut journal = Journal::fresh(roles);
        journal.begin(Some(&select), &mut ids, &"a".repeat(64))?;
        let mut resumed: Journal = serde_json::from_slice(&serde_json::to_vec(&journal)?)?;
        resumed.begin(Some(&select), &mut ids, &"a".repeat(64))?;
        assert!(resumed == journal);
        Ok(())
    }
}
