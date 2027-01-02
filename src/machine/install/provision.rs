//! One installation transaction and policy format for both service managers.
use super::{
    Install, activation,
    files::{self, Artifact, Directory, Documents},
    journal::{Deployment, Journal, Stage},
    platform::{
        self, JOBS, Jobs,
        identities::{self, Identities},
    },
    retirement,
};
use crate::machine::edge::{
    self,
    maintenance::{self, Fence},
};
use crate::state::private::Lock;
use crate::{
    ingress::issuer::{self, Anchor},
    machine::policy::*,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
use std::os::unix::fs::OpenOptionsExt;
use std::{fs::File, os::unix::fs::MetadataExt, path::Path};

pub(super) fn documents(machine: &Machine) -> Result<Documents> {
    let mut docs = platform::documents(machine);
    docs.insert(POLICY.into(), serde_json::to_string_pretty(machine)?);
    Ok(docs)
}

pub(super) fn directories(machine: &Machine) -> Vec<Directory> {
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
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    if let Some(review) = machine.review() {
        dirs.push(Directory::new(
            platform::review::RUNTIME,
            review.uid,
            edge,
            0o2750,
        ));
    }
    for a in machine.accounts.iter().filter(|a| a.enabled) {
        #[cfg(target_os = "linux")]
        dirs.push(Directory::new(a.directory(), 0, a.proof_gid, 0o710));
        #[cfg(target_os = "macos")]
        {
            // Every user-owned inode sits behind a root-owned search gate.
            // A repeated UID alone must not reach old state, approvals or IPC.
            dirs.push(Directory::new(a.directory(), 0, 0, 0o700).grant_search(a.os_uuid));
            dirs.push(Directory::new(a.approvals_root(), 0, issuer, 0o710).grant_search(a.os_uuid));
            dirs.push(Directory::new(a.runtime_root(), 0, edge, 0o710).grant_search(a.os_uuid));
        }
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
    // Include units being retired. An operator replacement or foreign
    // enablement link must stop a disable request before its first write.
    let mut known = documents(machine)?;
    for item in owned {
        known.extend(platform::documents(&item.machine));
    }
    for path in known.keys() {
        let versions: Vec<_> = owned
            .iter()
            .filter_map(|deployment| deployment.documents.get(path).map(String::as_str))
            .collect();
        complete &= files::matches(Path::new(path), &versions)?;
    }
    let prior: files::Links = owned
        .iter()
        .flat_map(|item| platform::links(&item.machine))
        .collect();
    let mut links = platform::links(machine);
    links.extend(prior.clone());
    for (path, target) in links {
        let exists = files::linked(Path::new(&path), &target)?;
        ensure!(
            !exists || prior.contains_key(&path),
            "existing link at {path} is not owned by this installation"
        );
        complete &= exists;
    }
    for dir in directories(machine) {
        let exists = dir.present()?;
        #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
        if exists && dir.path == Path::new(platform::review::RUNTIME) {
            ensure!(
                owned.iter().any(|d| d.machine.review().is_some()),
                "cannot adopt existing review runtime at {}",
                dir.path.display()
            );
        }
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
    identities: Vec<identities::Action>,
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
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    {
        complete &= super::review::preflight(
            owned,
            next,
            change.request.as_ref().and_then(|r| r.review()),
        )?;
    }
    #[cfg(target_os = "macos")]
    platform::Upgrade::preflight(journal, resume)?;
    if platform::switching(machine)? {
        ensure!(
            resume && next.is_some(),
            "listener handover has no matching pending installation"
        );
        complete = false;
    }
    #[cfg(target_os = "linux")]
    if let Some(previous) = &journal.installed {
        ids.check_retirements(&previous.machine, next)?;
    }
    let identities = ids.prepare(journal.roles, next, !journal.roles_created, &change.proofs)?;
    platform::verify_unit_paths()?;
    let jobs = Jobs::load(!owned.is_empty())?;
    #[cfg(target_os = "linux")]
    {
        if let Some(target) = next {
            platform::agents::require_hierarchy(target)?;
        }
        complete &= platform::boot::preflight(&jobs, owned, machine)?;
    }
    let owned_listeners: Vec<_> = owned.iter().map(|i| i.machine.local).collect();
    // Removing an extra pair must reload the job even when all requested
    // sockets are already present in the old, larger set.
    let reserved = next.is_some()
        && activation::reserved(&jobs, machine.local, &owned_listeners)?
        && (change.stage != Stage::Claiming
            || journal
                .installed
                .as_ref()
                .is_none_or(|old| old.machine.local == machine.local));
    #[cfg(target_os = "macos")]
    let reserved = reserved
        && (change.stage != Stage::Claiming
            || journal
                .installed
                .as_ref()
                .zip(change.next.as_ref())
                .is_none_or(|(old, new)| {
                    old.sha256 == new.sha256
                        && platform::same_listener(&old.documents, &new.documents)
                }));
    if let Some(next) = next {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        super::enrollment::preflight(next)?;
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

fn report(
    journal: &Journal,
    retirement: &retirement::Plan,
    changed: bool,
    resuming: bool,
    plan: bool,
) -> Result<Value> {
    let change = journal.pending.as_ref().unwrap();
    let removing = change.next.is_none();
    let item = change.next.as_ref().or(journal.installed.as_ref()).unwrap();
    let machine = &item.machine;
    let accounts: Vec<_> = machine
        .accounts
        .iter()
        .map(|a| {
            let fresh = change.proofs.contains_key(&a.id);
            let path = |actual: std::path::PathBuf| {
                // A read-only plan cannot reserve an enrollment UUID. Only an
                // existing enrollment or a journaled operation has a stable ID.
                if plan && fresh && !resuming {
                    actual
                        .display()
                        .to_string()
                        .replace(&a.id.to_string(), "<new-enrollment>")
                        .replace(&a.id.simple().to_string(), "<new-enrollment>")
                } else {
                    actual.display().to_string()
                }
            };
            json!({
                "login": a.login, "uid": a.uid, "alias": a.alias, "enabled": a.enabled && !removing,
                "allow_lan": a.allow_lan && !removing, "headless": a.headless && !removing,
                "streams": a.streams, "max_runs": a.max_runs, "max_names": a.max_names,
                "fresh": fresh, "state": path(a.state()), "runtime": path(a.runtime())
            })
        })
        .collect();
    let files: Vec<_> = documents(machine)?
        .into_keys()
        .chain(platform::links(machine).into_keys())
        .collect();
    let old_port = journal.installed.as_ref().map(|i| i.machine.local.public());
    let services = JOBS.into_iter().map(String::from);
    #[cfg(target_os = "linux")]
    let services = services.chain(platform::boot::names(machine));
    let services = services.collect::<Vec<_>>();
    let mut audiences = vec!["loopback"];
    if !removing && machine.accounts.iter().any(|a| a.allow_lan) {
        audiences.push("lan");
    }
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    if !removing && machine.tailnet.is_some() {
        audiences.push("tailnet");
    }
    let mut local =
        json!({"protocol": "tcp", "addresses": activation::addresses(machine.local.port)});
    if machine.local.extra() {
        local["addresses_443"] = json!(activation::addresses(443));
    }
    let result = json!({
        "schema": 1, "operation": if removing { "uninstall" } else { "install" },
        "rotate_intermediate": change.rotate_from.is_some(),
        "retirements": retirement.report()?,
        "plan": plan, "changed": changed, "resuming": resuming, "revision": machine.revision,
        "pending_stage": (plan && resuming).then_some(change.stage),
        "executable": EXECUTABLE, "sha256": item.sha256, "services": services,
        "edge_uid": machine.edge_uid, "issuer_uid": machine.issuer_uid,
        "files": files, "state": STATE, "runtime": RUNTIME, "accounts": accounts,
        "local": local,
        "previous_port": old_port, "backend": machine.backend,
        "lan": machine.lan, "audiences": audiences,
        "port_change": old_port.filter(|port| *port != machine.local.public()).map(|_| if machine.local.extra() { "New addresses have no port. Existing ones keep working. Apps use the new address at their next start." } else { "Existing HTTPS URLs, bookmarks, browser origins and callback allowlists will change." }),
        "trust": {"fingerprint": (!item.fingerprint.is_empty()).then_some(&item.fingerprint),
            "certificate": if removing { format!("{ARCHIVE}/{}.crt", item.fingerprint) } else { ANCHOR.to_owned() },
            "changed": false,
            "action": if removing { "Review and remove the exact CA separately on each client. Review external network access and DNS separately." }
                else if cfg!(target_os="macos") { "Sign in again after enrollment. Run parcela doctor and verify the root with parcela trust --export. System trust changes await macOS guest verification." }
                else { "Sign in again after enrollment. Run parcela doctor, then use parcela trust in a terminal for optional OS trust." }},
        "retained": if removing { vec!["source", "application data", "retired account state", "disabled service identities", "system trust"] } else { vec![] },
    });
    #[cfg(target_os = "linux")]
    let result = {
        let mut output = result;
        let boot_changes = journal
            .installed
            .as_ref()
            .map(|old| platform::boot::changes(old, change.next.as_ref()))
            .unwrap_or_default();
        output["boot_changes"] = json!(boot_changes);
        #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
        super::review::report(
            &mut output,
            journal.installed.as_ref().map(|d| &d.machine),
            change.next.as_ref().map(|d| &d.machine),
        );
        #[cfg(feature = "native-tailnet")]
        if !removing && let Some(policy) = &machine.tailnet {
            output["tailnet"] = json!({"policy":policy,"ready":null,
                "next":"Only local readiness is checked here. Verify private connectivity and approval separately."});
        } else if let Some(receipt) = &journal.tailnet_enrollment {
            output["tailnet"] = if removing {
                receipt.removal_report()
            } else {
                json!({"enabled":false,"next":"The device receipt and private state are retained. Review external approvals separately."})
            };
        }
        output
    };
    Ok(result)
}

pub(super) enum Operation<'a> {
    Install(&'a Install),
    Uninstall(&'a super::Uninstall),
}

pub(super) fn reconcile(
    operation: Operation<'_>,
    on_change: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    let (opts, plan) = match operation {
        Operation::Install(opts) => (Some(opts), opts.plan),
        Operation::Uninstall(opts) => (None, opts.plan),
    };
    // SAFETY: integer-only process identity queries.
    ensure!(
        unsafe { libc::geteuid() == 0 && libc::getuid() == 0 },
        "administrator privileges are required, including for an exact plan"
    );
    let mut artifact = Artifact::inspect()?;
    platform::check_host()?;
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
        let _maintenance = acquire(state, true)?;
        rollback(state)?;
        previous = Journal::read()?;
    }
    if opts.is_none()
        && previous
            .as_ref()
            .is_none_or(|j| j.installed.is_none() && j.pending.is_none())
    {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        if let Operation::Uninstall(args) = operation {
            ensure!(
                args.confirm_removed_device.is_none(),
                "no enrolled tailnet device"
            );
        }
        Jobs::load(false)?;
        return Ok(
            json!({"schema": 1, "operation":"uninstall", "plan":plan, "changed":false, "resuming":false, "pending_stage":null}),
        );
    }
    let mut ids = Identities::load()?;
    let mut journal = match &previous {
        Some(state) => state.clone(),
        None => Journal::fresh(ids.roles()?),
    };
    let owned = journal.owned().cloned().collect::<Vec<_>>();
    let resume = journal.pending.is_some();
    journal.begin(opts, &mut ids, &artifact.sha256)?;
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    if let Operation::Uninstall(args) = operation {
        super::enrollment::prepare_removal(
            &mut journal,
            args.confirm_removed_device.as_deref(),
            plan,
            &artifact.sha256,
        )?;
    }
    let retirement = retirement::Plan::prepare(&mut journal, resume)?;
    if journal
        .pending
        .as_ref()
        .is_some_and(|p| p.stage == Stage::Applied)
    {
        let result = report(&journal, &retirement, true, true, plan)?;
        validate_marker(&journal, true)?;
        if !plan {
            let _lock = installer_lock()?;
            ensure!(
                Journal::read()? == previous,
                "installation changed during completion"
            );
            commit(&mut journal)?;
        }
        return Ok(result);
    }
    check_issuer(&mut journal, opts.is_some_and(|o| o.rotate_intermediate))?;
    let mut check = preflight(&journal, &owned, &ids, resume)?;
    // The very first removal checkpoint is the deterministic fence.
    // Report it as a retry without relaxing fresh path checks.
    if opts.is_none() && !resume {
        check.resume = validate_marker(&journal, false)?;
    }
    if plan || !check.changes {
        let preview = report(&journal, &retirement, check.changes, check.resume, plan)?;
        check_activity(&journal, resume, plan.then_some(&preview))?;
        return Ok(preview);
    }
    on_change(&report(
        &journal,
        &retirement,
        check.changes,
        check.resume,
        true,
    )?)?;
    let _lock = installer_lock()?;
    ensure!(
        Journal::read()? == previous,
        "installation changed during preflight; rerun the plan"
    );
    let _maintenance = acquire(&journal, resume)?;
    retirement.check()?;
    if opts.is_some() && (!check.reserved || cfg!(target_os = "macos")) && !resume {
        journal.pending.as_mut().unwrap().original_units = platform::snapshot()?;
    }
    // An uninstall marker is completely determined by the installed
    // receipt. Publish it first, so even a crash before the next save
    // leaves the device inhibited. Other updates need a pending journal
    // first to recover the operator's new policy.
    if opts.is_some() {
        journal.save()?;
    }
    if let Some(fence) = journal.fence()? {
        files::write(&Fence::path(), &serde_json::to_string(&fence)?, 0o644, 0)?;
    }
    if opts.is_some() {
        provision(&mut journal, &check, &mut artifact, &retirement)?;
    } else {
        journal.save()?;
        remove(&mut journal, &check.jobs, &retirement)?;
    }
    let result = report(&journal, &retirement, check.changes, check.resume, false)?;
    commit(&mut journal)?;
    Ok(result)
}

/// A non-rotation request can straddle expiry while interrupted. Only the
/// explicit rotation command may then authorize replacing the expired key.
/// Keep its original transition and account proofs. Pin the digest before
/// saving intent so a retry after the atomic replacement cannot rotate twice.
fn check_issuer(journal: &mut Journal, rotate: bool) -> Result<()> {
    let change = journal.pending.as_mut().unwrap();
    let Some(target) = &change.next else {
        return Ok(());
    };
    if journal.installed.is_none()
        && files::inspect(&Path::new(SIGNER).join("issuer.pem"))?.is_none()
    {
        ensure!(!rotate, "no intermediate to rotate");
        return Ok(());
    }
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let expires = issuer::inspect_intermediate(
        Path::new(MAINTENANCE),
        Path::new(SIGNER),
        target.machine.issuer_uid,
        &target.fingerprint,
        now,
    )?;
    if expires <= now {
        let digest = files::signer_digest()?;
        ensure!(
            rotate || change.rotate_from.as_ref() == Some(&digest),
            "intermediate expired, use install --rotate-intermediate --plan and then install --rotate-intermediate"
        );
        change.rotate_from = Some(digest);
    } else {
        ensure!(
            !rotate || change.rotate_from.is_some(),
            "finish the pending installation before rotating"
        );
    }
    Ok(())
}

fn validate_marker(journal: &Journal, resume: bool) -> Result<bool> {
    let marker = Fence::read()?;
    ensure!(
        marker.is_none()
            || (resume
                || marker
                    .as_ref()
                    .is_some_and(|f| f.scope == maintenance::Scope::Uninstall))
                && marker == journal.fence()?,
        "unrecognized installation maintenance marker"
    );
    Ok(marker.is_some())
}

fn check_activity(journal: &Journal, resume: bool, preview: Option<&Value>) -> Result<()> {
    let fenced = validate_marker(journal, resume)?;
    let Some(fence) = journal.fence()? else {
        return Ok(());
    };
    let previous = &journal.installed.as_ref().unwrap().machine;
    let active = if fenced {
        // An upgrade may have already replaced the executable and uninstall
        // may have stopped both services. The matched marker records the
        // earlier successful check and has denied Prepare ever since.
        if files::inspect(Path::new(POLICY))?.is_none() {
            return Ok(());
        }
        let current = Machine::load()?;
        ensure!(
            journal.owned().any(|item| item.machine == current),
            "policy changed during maintenance"
        );
        // The staged edge intentionally waits for policy publication. Its
        // PID and the old control socket can both exist without a server.
        // The exact fence above proves quiescence. A matching handover
        // still requires a live edge confirmation at commit or rollback.
        if let Some(next) = journal.pending.as_ref().and_then(|p| p.next.as_ref())
            && platform::switching(&next.machine)?
        {
            return Ok(());
        }
        let original = &journal.installed.as_ref().unwrap().sha256;
        if !platform::Jobs::load(true)?.ready(&current) || !files::installed_artifact(original)? {
            return Ok(());
        }
        edge::active_accounts(&current)?
    } else {
        edge::active_accounts(previous)?
    };
    super::activity::require_idle(&fence.scope, active, previous, preview)
}

fn acquire(journal: &Journal, resume: bool) -> Result<Option<Lock>> {
    let guard = journal
        .fence()?
        .map(|_| maintenance::exclusive())
        .transpose()?;
    check_activity(journal, resume, None)?;
    Ok(guard)
}

fn commit(journal: &mut Journal) -> Result<()> {
    if journal.fence()?.is_some() {
        journal.pending.as_mut().unwrap().stage = Stage::Applied;
        journal.save()?;
        if validate_marker(journal, true)? {
            files::remove(&Fence::path())?;
        }
    }
    journal.installed = journal.pending.take().unwrap().next;
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    if journal.installed.is_none() {
        journal.tailnet_enrollment = None;
    }
    journal.save()
}

pub(super) fn installer_lock() -> Result<Lock> {
    files::parents(Path::new(STATE))?;
    files::parents(Path::new(files::CONFIG))?;
    let lock = Lock::exclusive(File::open(files::CONFIG)?)
        .context("another installer owns the machine")?;
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    if let Some(meta) = files::inspect(Path::new(EDGE_STATE))? {
        ensure!(meta.is_dir(), "invalid private edge directory");
        // An enrollment helper takes the shared side before verifying
        // its live parent. The installer lock prevents another launch.
        let directory = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(EDGE_STATE)?;
        Lock::exclusive(directory).context("previous device helper has not exited")?;
    }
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
    platform::rollback(
        next,
        #[cfg(target_os = "linux")]
        journal.installed.as_ref(),
        #[cfg(target_os = "macos")]
        journal.installed.as_ref().map(|d| &d.machine),
        &pending.original_units,
        #[cfg(target_os = "macos")]
        platform::Upgrade::pending(journal),
    )?;
    #[cfg(target_os = "macos")]
    if journal.installed.is_none() {
        if files::inspect(Path::new(EXECUTABLE))?.is_some() {
            ensure!(
                files::installed_artifact(&pending.next.as_ref().unwrap().sha256)?,
                "staged executable changed during listener rollback"
            );
            files::remove(Path::new(EXECUTABLE))?;
        }
        files::retire(
            &Path::new(RUNTIME).join("edge"),
            &Path::new(RUNTIME)
                .join("retired")
                .join(format!("edge-{}", next.id)),
        )?;
    }
    if validate_marker(journal, true)? {
        files::remove(&Fence::path())?;
    }
    journal.pending = None;
    if journal.roles_created {
        journal.save()
    } else {
        files::remove(Path::new(files::RECEIPT))
    }
}

#[cfg(target_os = "macos")]
fn stage_daemons(journal: &mut Journal, check: &Preflight, artifact: &mut Artifact) -> Result<()> {
    ensure!(
        journal.installed.is_none(),
        "cannot stage an existing deployment"
    );
    let edge = journal.roles.edge;
    identities::provision(&check.identities)?;
    Identities::load()?.prepare(journal.roles, None, false, &Default::default())?;
    Directory::new(RUNTIME, 0, 0, 0o755).create()?;
    Directory::new(Path::new(RUNTIME).join("edge"), edge, edge, 0o755).create()?;
    files::parents(Path::new("/opt/parcela/bin"))?;
    artifact.install()?;
    journal.roles_created = true;
    journal.pending.as_mut().unwrap().stage = Stage::Claiming;
    journal.save()
}

fn provision(
    journal: &mut Journal,
    check: &Preflight,
    artifact: &mut Artifact,
    retirement: &retirement::Plan,
) -> Result<()> {
    #[cfg(target_os = "macos")]
    if journal.pending.as_ref().unwrap().stage == Stage::Staging {
        stage_daemons(journal, check, artifact)?;
    }
    platform::prepare_paths()?;
    let pending = journal.pending.as_ref().unwrap();
    let machine = &pending.next.as_ref().unwrap().machine;
    let claim = if check.reserved {
        Ok(())
    } else {
        #[cfg(target_os = "linux")]
        {
            platform::reserve(machine, &check.jobs)
        }
        #[cfg(target_os = "macos")]
        {
            platform::reserve(
                machine,
                &check.jobs,
                platform::Upgrade::pending(journal).filter(|_| pending.stage == Stage::Claiming),
                artifact,
            )
        }
    };
    if let Err(failure) = claim {
        if pending.stage == Stage::Claiming {
            rollback(journal).with_context(|| {
                format!("listener handover failed ({failure:#}); rollback not verified")
            })?;
            return Err(failure.context("listener handover rolled back"));
        }
        return Err(failure.context("cannot resume until the selected loopback port is available"));
    }
    if pending.stage == Stage::Claiming {
        let pending = journal.pending.as_mut().unwrap();
        pending.stage = Stage::Provisioning;
        pending.original_units.clear();
        journal.save()?;
    }
    #[cfg(target_os = "macos")]
    if let Some(upgrade) = platform::Upgrade::pending(journal) {
        upgrade.finish()?;
    }
    let change = journal.pending.as_ref().unwrap();
    let machine = &change.next.as_ref().unwrap().machine;
    #[cfg(target_os = "linux")]
    identities::provision(&check.identities)?;
    Identities::load()?.prepare(journal.roles, Some(machine), false, &Default::default())?;
    for path in [files::CONFIG, "/opt/parcela/bin"] {
        files::parents(Path::new(path))?;
    }
    for dir in directories(machine) {
        dir.create()?;
    }
    for account in &machine.accounts {
        if let Some(proof) = change.proofs.get(&account.id) {
            files::write_proof(account, proof)?;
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
    apply(journal, check, artifact, retirement)
}

fn apply(
    journal: &mut Journal,
    check: &Preflight,
    artifact: &mut Artifact,
    retirement: &retirement::Plan,
) -> Result<()> {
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

    #[cfg(target_os = "linux")]
    if let Some(previous) = old {
        platform::boot::deactivate(previous, Some(target), &check.jobs)?;
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    super::review::apply(
        old.map(|d| &d.machine),
        Some(machine),
        change.request.as_ref().and_then(|r| r.review()),
    )?;
    artifact.install()?;
    for (path, text) in platform::documents(machine) {
        files::write(Path::new(&path), &text, 0o644, 0)?;
    }
    for (path, target) in platform::links(machine) {
        files::link(Path::new(&path), &target)?;
    }
    let upgrade = old.is_some_and(|d| d.sha256 != target.sha256 || d.machine.lan != machine.lan);
    let restart_both = platform::before_policy(machine, rotate, upgrade, check.reserved)?;
    // Last durable commit point: PID 1 must already own every socket.
    files::write(
        Path::new(POLICY),
        &serde_json::to_string_pretty(machine)?,
        0o644,
        0,
    )?;
    retirement.apply()?;
    platform::activate(
        machine,
        restart_both,
        !check.reserved || !check.jobs.ready(machine) || check.resume,
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        old.is_some_and(|d| d.machine.tailnet != machine.tailnet),
    )
}

fn remove(journal: &mut Journal, jobs: &Jobs, retirement: &retirement::Plan) -> Result<()> {
    let previous = journal
        .installed
        .as_ref()
        .context("no deployment to remove")?;
    let archived = Path::new(ARCHIVE).join(format!("{}.crt", previous.fingerprint));
    if files::inspect(Path::new(ANCHOR))?.is_some() {
        files::parents(Path::new(ARCHIVE))?;
        Anchor::read(Path::new(ANCHOR), 0)?.write(&archived)?;
    }
    ensure!(
        Anchor::read(&archived, 0)?.fingerprint() == previous.fingerprint,
        "CA archive mismatch"
    );
    #[cfg(target_os = "linux")]
    platform::boot::deactivate(previous, None, jobs)?;
    platform::stop(jobs)?;
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    super::enrollment::sign_out(journal)?;
    let machine = &journal.installed.as_ref().unwrap().machine;
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    super::review::apply(Some(machine), None, None)?;
    for path in platform::links(machine).keys() {
        files::remove(Path::new(path))?;
    }
    for path in documents(machine)?.keys() {
        files::remove(Path::new(path))?;
    }
    platform::removed()?;
    retirement.apply()?;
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
