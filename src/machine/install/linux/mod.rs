mod files;
mod identities;
mod journal;
mod plan;
mod systemd;

use super::{Install, activation};
use crate::machine::edge;
use crate::{
    ingress::issuer::{self, Anchor},
    machine::policy::{self, *},
};
use anyhow::{Context, Result, ensure};
use files::{Artifact, Directory, Documents};
use identities::Identities;
use journal::{Deployment, Journal, Stage};
use serde_json::{Value, json};
use std::{
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};
use systemd::{EDGE_JOB, ISSUER_JOB, JOBS, Jobs};

fn tool(name: &str) -> Result<PathBuf> {
    for base in ["/usr/bin", "/usr/sbin"] {
        let path = PathBuf::from(base).join(name);
        if files::inspect(&path)?.is_some() {
            ensure!(
                admin_file(&path)?.metadata()?.mode() & 0o100 != 0,
                "{} is not executable",
                path.display()
            );
            return Ok(path);
        }
    }
    anyhow::bail!("system tool {name} is required")
}

fn command(name: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(tool(name)?)
        .args(args)
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin")
        .env("LC_ALL", "C")
        .env("SYSTEMD_COLORS", "0")
        .env("SYSTEMD_PAGER", "cat")
        .output()
        .with_context(|| format!("execute {name}"))?;
    ensure!(
        output.status.success(),
        "{name} {} failed: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn documents(machine: &Machine) -> Result<Documents> {
    let mut docs = systemd::units(machine.local.port);
    docs.insert(systemd::TMPFILES.into(), systemd::runtime(machine));
    docs.insert(POLICY.into(), serde_json::to_string_pretty(machine)?);
    Ok(docs)
}

fn directories(machine: &Machine) -> Vec<Directory> {
    let (edge, issuer) = (machine.edge_uid, machine.issuer_uid);
    let mut dirs = vec![
        Directory::new(MAINTENANCE, 0, 0, 0o700),
        Directory::new(SIGNER, 0, issuer, 0o750),
        Directory::new(EDGE_STATE, edge, issuer, 0o2750),
        Directory::new(APPROVALS, 0, 0, 0o711),
        Directory::new(RUNTIME, 0, 0, 0o755),
        Directory::new(format!("{RUNTIME}/edge"), edge, edge, 0o755),
        Directory::new(format!("{RUNTIME}/issuer"), issuer, edge, 0o2750),
    ];
    for a in machine.accounts.iter().filter(|a| a.enabled) {
        dirs.push(Directory::new(a.directory(), 0, a.proof_gid, 0o710));
        dirs.push(Directory::new(a.state(), a.uid, a.gid, 0o700));
        dirs.push(Directory::new(a.approvals(), a.uid, issuer, 0o2750));
        dirs.push(Directory::new(a.runtime(), a.uid, edge, 0o2750));
    }
    dirs
}

fn check_paths(owned: &[Deployment], machine: &Machine) -> Result<bool> {
    let managed = !owned.is_empty();
    let allowed: Vec<_> = owned.iter().map(|i| i.sha256.as_str()).collect();
    let mut complete = files::check_binary(&allowed)?;
    for path in documents(machine)?.keys() {
        let versions: Vec<_> = owned
            .iter()
            .filter_map(|deployment| deployment.documents.get(path).map(String::as_str))
            .collect();
        complete &= files::matches(Path::new(path), &versions)?;
    }
    for (path, target) in systemd::links() {
        let exists = files::linked(Path::new(&path), &target)?;
        ensure!(
            !exists || managed,
            "existing link at {path} is not owned by this installation"
        );
        complete &= exists;
    }
    for dir in directories(machine) {
        let exists = dir.present()?;
        ensure!(
            !exists
                || managed
                || dir.path == Path::new(MAINTENANCE)
                || dir.path == Path::new(SIGNER)
                || dir.path == Path::new(APPROVALS)
                || dir.path == Path::new(RUNTIME),
            "cannot adopt existing state at {}",
            dir.path.display()
        );
        complete &= exists;
    }
    for (file, mode, gid) in [
        (format!("{MAINTENANCE}/root.pem"), 0o400, None),
        (
            format!("{SIGNER}/issuer.pem"),
            0o440,
            Some(machine.issuer_uid),
        ),
        (ANCHOR.into(), 0o444, None),
    ] {
        let path = Path::new(&file);
        if files::inspect(path)?.is_some() {
            ensure!(managed, "unrecognized key material at {file}");
            let m = admin_file(path)?.metadata()?;
            ensure!(
                m.mode() & 0o7777 == mode && gid.is_none_or(|g| m.gid() == g),
                "unsafe key permissions at {file}"
            );
        } else {
            complete = false;
        }
    }
    if files::inspect(Path::new(ANCHOR))?.is_some() {
        let fingerprint = Anchor::read(Path::new(ANCHOR), 0)?.fingerprint();
        ensure!(
            owned
                .iter()
                .all(|item| item.fingerprint.is_empty() || item.fingerprint == fingerprint),
            "CA fingerprint changed"
        );
    }
    Ok(complete)
}

struct Preflight {
    changes: bool,
    identities: Vec<String>,
    reserved: bool,
    resume: bool,
    jobs: Jobs,
}

fn preflight(
    journal: &Journal,
    owned: &[Deployment],
    ids: &Identities,
    resume: bool,
) -> Result<Preflight> {
    let change = journal.pending.as_ref().unwrap();
    let next = change.next.as_ref().map(|target| &target.machine);
    let machine = next
        .or_else(|| journal.installed.as_ref().map(|i| &i.machine))
        .unwrap();
    let mut complete = check_paths(owned, machine)?;
    if systemd::switching(machine)? {
        ensure!(
            resume && next.is_some(),
            "listener handover has no matching pending installation"
        );
        complete = false;
    }
    let identities = ids.prepare(journal.roles, next, !journal.roles_created, &change.proofs)?;
    systemd::verify_unit_paths()?;
    let jobs = Jobs::load(!owned.is_empty())?;
    let owned_ports: Vec<_> = owned.iter().map(|i| i.machine.local.port).collect();
    let reserved = next.is_some() && jobs.check_port(machine.local.port, &owned_ports)?;
    if let Some(next) = next {
        for a in next.accounts.iter().filter(|a| a.enabled) {
            if let Some(proof) = change.proofs.get(&a.id) {
                ensure!(
                    digest(proof.as_bytes()) == a.proof_sha256,
                    "pending enrollment proof mismatch"
                );
                if files::inspect(&a.proof_file())?.is_some() {
                    ensure!(
                        resume && *proof == a.read_proof()?,
                        "unexpected existing proof for {}",
                        a.login
                    );
                }
            } else {
                a.verify(&a.read_proof()?)
                    .with_context(|| format!("disable {} before re-enrolling it", a.login))?;
                ensure!(
                    files::inspect(&a.state())?.is_some(),
                    "private state missing for {}; do not recreate it implicitly",
                    a.login
                );
            }
        }
        complete &= reserved && jobs.ready(machine);
    }
    if let Some(previous) = &journal.installed {
        ensure!(
            resume || files::inspect(Path::new(ANCHOR))?.is_some(),
            "CA root missing; inspect before recovery"
        );
        if next.is_some() {
            for path in [
                format!("{MAINTENANCE}/root.pem"),
                format!("{SIGNER}/issuer.pem"),
                EDGE_STATE.into(),
            ] {
                ensure!(
                    files::inspect(Path::new(&path))?.is_some(),
                    "required state missing at {path}"
                );
            }
        }
        ensure!(
            next.is_none_or(|m| m.id == previous.machine.id),
            "cannot change installation identity"
        );
    }
    if let Some(previous) = &journal.installed {
        if next.is_some() || !resume || files::inspect(Path::new(EDGE_STATE))?.is_some() {
            edge::store::validate(&previous.machine)?;
        }
    } else if change.stage == Stage::Ready {
        edge::store::validate(machine)?;
    }
    let changes = resume || !complete || !identities.is_empty() || change.next != journal.installed;
    if !changes {
        edge::confirm(machine)
            .context("unchanged installation did not confirm the requested policy")?;
    }
    Ok(Preflight {
        changes,
        identities,
        reserved,
        resume,
        jobs,
    })
}

fn report(journal: &Journal, check: &Preflight, plan: bool) -> Result<Value> {
    let change = journal.pending.as_ref().unwrap();
    let removing = change.next.is_none();
    let item = change.next.as_ref().or(journal.installed.as_ref()).unwrap();
    let machine = &item.machine;
    let accounts: Vec<_> = machine.accounts.iter().map(|a| json!({
        "login": a.login, "uid": a.uid, "alias": a.alias, "enabled": a.enabled && !removing,
        "streams": a.streams, "max_runs": a.max_runs, "max_names": a.max_names,
        "fresh": change.proofs.contains_key(&a.id), "state": a.state(), "runtime": a.runtime()
    })).collect();
    let files: Vec<_> = documents(machine)?
        .into_keys()
        .chain(systemd::links().into_keys())
        .collect();
    let old_port = journal.installed.as_ref().map(|i| i.machine.local.port);
    Ok(json!({
        "schema": 1, "operation": if removing { "uninstall" } else { "install" },
        "rotate_intermediate": change.rotate_from.is_some(),
        "plan": plan, "changed": check.changes, "resuming": check.resume, "revision": machine.revision,
        "executable": EXECUTABLE, "sha256": item.sha256, "services": JOBS,
        "edge_uid": machine.edge_uid, "issuer_uid": machine.issuer_uid,
        "files": files, "state": STATE, "runtime": RUNTIME, "accounts": accounts,
        "local": {"protocol": "tcp", "addresses": activation::addresses(machine.local.port)},
        "previous_port": old_port, "backend": machine.backend, "audiences": ["loopback"],
        "port_change": old_port.filter(|port| *port != machine.local.port).map(|_| "Existing HTTPS URLs, bookmarks, browser origins and callback allowlists will change."),
        "trust": {"fingerprint": (!item.fingerprint.is_empty()).then_some(&item.fingerprint),
            "certificate": if removing { format!("{ARCHIVE}/{}.crt", item.fingerprint) } else { ANCHOR.to_owned() },
            "changed": false,
            "action": if removing { "Review and remove the exact CA separately on each client. No external DNS or network grants were configured." }
                else { "Sign in again after enrollment. Run parcela doctor, then use parcela trust in a terminal for optional OS trust." }},
        "retained": if removing { vec!["source", "application data", "retired account state", "disabled service identities", "system trust"] } else { vec![] },
    }))
}

pub(super) fn reconcile(opts: Option<&Install>, plan: bool) -> Result<Value> {
    // SAFETY: integer-only process identity queries.
    ensure!(
        unsafe { libc::geteuid() == 0 && libc::getuid() == 0 },
        "administrator privileges are required, including for an exact plan"
    );
    let mut artifact = Artifact::inspect()?;
    admin_directory(Path::new("/run/systemd/system"))
        .context("native setup requires a running systemd Linux host")?;
    for name in ["systemctl", "systemd-sysusers", "groupdel"] {
        tool(name)?;
    }
    ensure!(
        files::inspect(Path::new("/usr/bin/parcela"))?.is_none(),
        "an existing /usr/bin/parcela would shadow this installation"
    );
    let mut previous = Journal::read()?;
    if !plan
        && let Some(state) = previous.as_mut()
        && state
            .pending
            .as_ref()
            .is_some_and(|pending| pending.stage == Stage::Claiming)
    {
        eprintln!("Recovering interrupted loopback handover before replanning {POLICY}");
        let _lock = installer_lock()?;
        ensure!(
            Journal::read()?.as_ref() == Some(state),
            "installation changed before recovery"
        );
        rollback(state)?;
        previous = Journal::read()?;
    }
    if opts.is_none()
        && previous
            .as_ref()
            .is_none_or(|j| j.installed.is_none() && j.pending.is_none())
    {
        Jobs::load(false)?;
        return Ok(json!({"schema": 1, "operation":"uninstall", "plan":plan, "changed":false}));
    }
    let mut ids = Identities::load()?;
    let mut journal = match &previous {
        Some(state) => state.clone(),
        None => Journal::fresh(ids.roles()?),
    };
    let owned = journal.owned().cloned().collect::<Vec<_>>();
    let resume = journal.pending.is_some();
    journal.begin(opts, &mut ids, &artifact.sha256)?;
    let check = preflight(&journal, &owned, &ids, resume)?;
    let reassignment = journal.reassigning_ports().filter(|_| !resume);
    if plan || !check.changes {
        if let Some(active) = reassignment {
            edge::check_quiescent(active)?;
        }
        return report(&journal, &check, plan);
    }
    eprintln!(
        "{}",
        serde_json::to_string_pretty(&report(&journal, &check, true)?)?
    );
    let _lock = installer_lock()?;
    ensure!(
        Journal::read()? == previous,
        "installation changed during preflight; rerun the plan"
    );
    // Keep the exclusive machine reservation through policy publication
    // and confirmation. An old run must never inherit a different port map.
    let _maintenance = reassignment.map(edge::quiescent).transpose()?;
    if opts.is_some() && !check.reserved && !resume {
        journal.pending.as_mut().unwrap().original_units = systemd::snapshot()?;
    }
    journal.save()?;
    if opts.is_some() {
        prepare(&mut journal, &check)?;
        apply(&mut journal, &check, &mut artifact)?;
    } else {
        remove(&journal, &check.jobs)?;
    }
    let result = report(&journal, &check, false)?;
    journal.installed = journal.pending.take().unwrap().next;
    journal.save()?;
    Ok(result)
}

fn installer_lock() -> Result<File> {
    files::parents(Path::new(STATE))?;
    files::parents(Path::new(files::CONFIG))?;
    let lock = File::open(files::CONFIG)?;
    lock.try_lock()
        .context("another installer owns the machine")?;
    Ok(lock)
}

fn rollback(journal: &mut Journal) -> Result<()> {
    let pending = journal.pending.as_ref().context("no pending handover")?;
    ensure!(
        pending.stage == Stage::Claiming,
        "cannot roll back a committed listener"
    );
    let next = &pending
        .next
        .as_ref()
        .context("no pending listener")?
        .machine;
    systemd::rollback(
        next,
        journal.installed.as_ref().map(|d| &d.machine),
        &pending.original_units,
    )?;
    journal.pending = None;
    if journal.roles_created {
        journal.save()
    } else {
        files::remove(Path::new(files::RECEIPT))
    }
}

fn prepare(journal: &mut Journal, check: &Preflight) -> Result<()> {
    files::parents(Path::new("/etc/systemd/system"))?;
    let pending = journal.pending.as_ref().unwrap();
    let machine = &pending.next.as_ref().unwrap().machine;
    if !check.reserved
        && let Err(failure) = systemd::reserve(machine, &check.jobs)
    {
        if pending.stage == Stage::Claiming {
            rollback(journal).with_context(|| {
                format!("listener handover failed ({failure:#}); rollback not verified")
            })?;
            return Err(failure.context("listener handover rolled back; choose another free port"));
        }
        return Err(failure.context("cannot resume until the selected loopback port is available"));
    }
    if pending.stage == Stage::Claiming {
        let pending = journal.pending.as_mut().unwrap();
        pending.stage = Stage::Provisioning;
        pending.original_units.clear();
        journal.save()?;
    }
    let change = journal.pending.as_ref().unwrap();
    let machine = &change.next.as_ref().unwrap().machine;
    identities::provision(&check.identities)?;
    Identities::load()?.prepare(journal.roles, Some(machine), false, &Default::default())?;
    for path in [
        files::CONFIG,
        "/opt/parcela/bin",
        "/etc/tmpfiles.d",
        "/etc/systemd/system",
    ] {
        files::parents(Path::new(path))?;
    }
    for dir in directories(machine) {
        dir.create()?;
    }
    for account in &machine.accounts {
        if let Some(proof) = change.proofs.get(&account.id) {
            files::write(&account.proof_file(), proof, 0o440, account.proof_gid)?;
            account.verify(&account.read_proof()?)?;
        }
    }
    if change.stage == Stage::Provisioning {
        if journal.installed.is_none() {
            edge::store::provision(machine)?;
        }
        journal.roles_created = true;
        journal.pending.as_mut().unwrap().stage = Stage::Ready;
        journal.save()?;
    }
    Ok(())
}

fn apply(journal: &mut Journal, check: &Preflight, artifact: &mut Artifact) -> Result<()> {
    let change = journal.pending.as_mut().unwrap();
    ensure!(
        change.stage == Stage::Ready,
        "machine registry has not been provisioned"
    );
    let target = change.next.as_mut().unwrap();
    let machine = &target.machine;
    let old = journal.installed.as_ref();
    let maintenance = Path::new(MAINTENANCE);
    let signer = Path::new(SIGNER);
    let rotate = change.rotate_from.is_some();
    let anchor = if let Some(before) = &change.rotate_from
        && files::signer_digest()? == *before
    {
        issuer::rotate_intermediate(maintenance, signer, machine.issuer_uid)?
    } else {
        issuer::provision(maintenance, signer, machine.issuer_uid)?
    };
    ensure!(
        target.fingerprint.is_empty() || target.fingerprint == anchor.fingerprint(),
        "CA root changed"
    );
    anchor.write(Path::new(ANCHOR))?;
    target.fingerprint = anchor.fingerprint();

    artifact.install()?;
    for (path, text) in systemd::units(machine.local.port) {
        files::write(Path::new(&path), &text, 0o644, 0)?;
    }
    files::write(
        Path::new(systemd::TMPFILES),
        &systemd::runtime(machine),
        0o644,
        0,
    )?;
    for (path, target) in systemd::links() {
        files::link(Path::new(&path), &target)?;
    }
    let upgrade = old.is_some_and(|d| d.sha256 != target.sha256);
    let restart_both = upgrade
        || rotate && (!check.reserved || files::inspect(Path::new(systemd::SWITCH))?.is_some());
    if rotate && !restart_both {
        // The edge refreshes cached leaves on the new policy revision. Wait
        // until new signing requests will reach the replacement issuer.
        systemd::control(&["restart", ISSUER_JOB])?;
        systemd::wait_for_issuer(machine)?;
    }
    // Last durable commit point: PID 1 must already own both addresses.
    files::write(
        Path::new(POLICY),
        &serde_json::to_string_pretty(machine)?,
        0o644,
        0,
    )?;
    if let Some(previous) = old {
        for account in previous.machine.accounts.iter().filter(|a| a.enabled) {
            if !machine
                .accounts
                .iter()
                .any(|a| a.enabled && a.id == account.id)
            {
                revoke(account)?;
            }
        }
    }
    systemd::finish_switch(machine)?;
    if restart_both || !check.reserved || !check.jobs.ready(machine) || check.resume {
        systemd::verify_unit_paths()?;
        systemd::control(&["daemon-reload"])?;
        Jobs::load(true)?;
    }
    if restart_both {
        systemd::control(&["restart", ISSUER_JOB, EDGE_JOB])?;
    } else if !check.reserved || !check.jobs.ready(machine) || check.resume {
        systemd::control(&["start", ISSUER_JOB, EDGE_JOB])?;
    }
    systemd::wait_ready(machine)
}

fn revoke(account: &Account) -> Result<()> {
    files::remove(&account.proof_file())?;
    files::retire(
        &account.directory(),
        &Path::new(files::RETIRED).join(account.id.to_string()),
    )?;
    files::retire(
        &account.approvals(),
        &Path::new(files::RETIRED).join(format!("approvals-{}", account.id)),
    )?;
    files::retire(
        &account.runtime(),
        &Path::new(RUNTIME)
            .join("retired")
            .join(account.id.to_string()),
    )?;
    Identities::load()?.release_group(account)
}

fn remove(journal: &Journal, jobs: &Jobs) -> Result<()> {
    let previous = journal
        .installed
        .as_ref()
        .context("no deployment to remove")?;
    let machine = &previous.machine;
    let archived = Path::new(ARCHIVE).join(format!("{}.crt", previous.fingerprint));
    if files::inspect(Path::new(ANCHOR))?.is_some() {
        files::parents(Path::new(ARCHIVE))?;
        Anchor::read(Path::new(ANCHOR), 0)?.write(&archived)?;
    }
    ensure!(
        Anchor::read(&archived, 0)?.fingerprint() == previous.fingerprint,
        "CA archive mismatch"
    );
    let mut stop = vec!["stop"];
    stop.extend(JOBS.into_iter().filter(|unit| jobs.active(unit)));
    if stop.len() > 1 {
        systemd::control(&stop)?;
    }
    for path in systemd::links().keys() {
        files::remove(Path::new(path))?;
    }
    for path in documents(machine)?.keys() {
        files::remove(Path::new(path))?;
    }
    systemd::control(&["daemon-reload"])?;
    for account in machine.accounts.iter().filter(|a| a.enabled) {
        revoke(account)?;
    }
    for role in ["issuer", "edge"] {
        files::retire(
            &Path::new(RUNTIME).join(role),
            &Path::new(RUNTIME)
                .join("retired")
                .join(format!("{role}-{}", machine.id)),
        )?;
    }
    files::retire(
        Path::new(EDGE_STATE),
        &Path::new(files::RETIRED).join(format!("edge-{}", machine.id)),
    )?;
    for path in [
        format!("{SIGNER}/issuer.pem"),
        format!("{MAINTENANCE}/root.pem"),
        ANCHOR.into(),
        EXECUTABLE.into(),
    ] {
        files::remove(Path::new(&path))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
