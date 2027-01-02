#[cfg(feature = "native-headless")]
use super::super::journal::Deployment;
use super::super::{
    Install,
    journal::{Journal, Stage},
    plan::Request,
};
use super::*;
use crate::machine::policy::*;
use identities::{Identities, Roles};
use std::collections::BTreeMap;
use uuid::Uuid;

const PASSWD: &str = "root:x:0:0::/root:/bin/sh\nalice:x:1100:1200::/home/alice:/bin/sh\nbob:x:1101:1200::/home/bob:/bin/sh\n";
const GROUPS: &str = "root:x:0:\nusers:x:1200:alice,bob\n";
const SHA256: &str = "dfc5a2ca286ba30e84590e6d27490d2c23546665b77ac2fd57043342d54b5f42";

fn fixture() -> (Identities, Roles) {
    let mut ids = Identities::new(PASSWD.into(), GROUPS.into());
    let roles = ids.roles().unwrap();
    (ids, roles)
}

fn enroll(names: &[&str]) -> Install {
    Install {
        account: names.iter().map(|n| n.to_string()).collect(),
        ..Default::default()
    }
}

fn plan(
    opts: Install,
    roles: Roles,
    ids: &mut Identities,
    previous: Option<&Machine>,
) -> Result<(Machine, BTreeMap<Uuid, String>)> {
    Request::from_args(&opts, previous)?.apply(roles, ids, previous)
}

#[test]
fn extra_port_is_preserved_across_unrelated_operator_changes() -> Result<()> {
    let (mut ids, roles) = fixture();
    let (mut current, _) = plan(enroll(&["alice"]), roles, &mut ids, None)?;
    let accounts = current.accounts.clone();
    for (port, https_443, expected) in [
        (None, Some(true), vec![1443, 443]),
        (Some(443), None, vec![443]),
        (Some(32443), None, vec![32443, 443]),
        (None, Some(false), vec![32443]),
    ] {
        let request = Install {
            port,
            https_443,
            ..Default::default()
        };
        let (next, proofs) = plan(request, roles, &mut ids, Some(&current))?;
        assert!(proofs.is_empty());
        assert_eq!(next.accounts, accounts);
        assert_eq!(next.revision, current.revision + 1);
        assert_eq!(next.local.ports().collect::<Vec<_>>(), expected);
        current = next;
    }
    Ok(())
}

#[test]
fn reconciliation_never_resets_proofs_or_changes_the_first_alias() {
    let (mut ids, roles) = fixture();
    let (one, proofs) = plan(enroll(&["alice=alice-local"]), roles, &mut ids, None).unwrap();
    assert_eq!(one.local.port, 1443);
    assert_eq!(
        one.backend,
        Backend {
            first: 20_000,
            last: 29_999
        }
    );
    let first = &one.accounts[0];
    assert_eq!(proofs.len(), 1);
    assert_eq!(first.proof_sha256, digest(proofs[&first.id].as_bytes()));
    assert!(
        !serde_json::to_string(&one)
            .unwrap()
            .contains(&proofs[&first.id])
    );
    let (same, proofs) = plan(enroll(&["alice"]), roles, &mut ids, Some(&one)).unwrap();
    assert_eq!(one, same);
    assert!(proofs.is_empty());
    for bad in [
        vec!["alice=changed"],
        vec!["bob=alice-local"],
        vec!["bob=dashboard"],
        vec!["bob", "bob=a"],
        vec!["root"],
        vec!["--shell"],
    ] {
        assert!(plan(enroll(&bad), roles, &mut ids, Some(&one)).is_err());
    }
    let (two, proofs) = plan(enroll(&["bob"]), roles, &mut ids, Some(&one)).unwrap();
    assert_eq!(two.accounts[0], *first);
    assert_eq!(two.revision, 2);
    assert_eq!(proofs.len(), 1);
    assert_ne!(two.accounts[1].proof_gid, first.proof_gid);
}

#[test]
fn recycled_uid_requires_explicit_disable_and_fresh_enrollment() {
    let (mut ids, roles) = fixture();
    let (old, _) = plan(enroll(&["alice"]), roles, &mut ids, None).unwrap();
    ids.passwd = ids.passwd.replace("alice", "replacement");
    assert!(plan(enroll(&["replacement"]), roles, &mut ids, Some(&old)).is_err());
    let replace = || Install {
        reenroll: vec!["replacement".into()],
        ..Default::default()
    };
    assert!(plan(replace(), roles, &mut ids, Some(&old)).is_err());
    let disable = || Install {
        disable: vec!["alice".into()],
        ..Default::default()
    };
    let (off, _) = plan(disable(), roles, &mut ids, Some(&old)).unwrap();
    assert!(off.account(1100).is_err());
    assert_eq!(plan(disable(), roles, &mut ids, Some(&off)).unwrap().0, off);
    assert!(plan(enroll(&["replacement"]), roles, &mut ids, Some(&off)).is_err());
    let (fresh, tokens) = plan(replace(), roles, &mut ids, Some(&off)).unwrap();
    let a = fresh.account(1100).unwrap();
    assert_ne!(a.id, old.accounts[0].id);
    assert_ne!(a.proof_sha256, old.accounts[0].proof_sha256);
    assert_ne!(a.state(), old.accounts[0].state());
    assert_eq!(tokens.len(), 1);
    assert_eq!(fresh.revision, 3);
}

#[test]
fn quotas_and_declarative_policy_are_checked_before_provisioning() {
    let (mut ids, roles) = fixture();
    let policy = "schema: 1\nlocal: {port: 443}\nbackend: {first: 29001, last: 29001}\naccounts:\n- login: alice\n  uid: 1100\n  streams: 32\n";
    let req: Request = serde_saphyr::from_str(policy).unwrap();
    let (machine, _) = req.apply(roles, &mut ids, None).unwrap();
    assert_eq!(machine.local.port, 443);
    assert_eq!(machine.backend.first, machine.backend.last);
    assert_eq!(machine.accounts[0].streams, 32);
    let forged: Request = serde_saphyr::from_str(&policy.replace("1100", "1101")).unwrap();
    assert!(forged.apply(roles, &mut ids, None).is_err());
    for value in [
        "command: echo",
        "tailnet: {}",
        "project: /tmp",
        "trust: true",
    ] {
        assert!(serde_saphyr::from_str::<Request>(&format!("{policy}{value}")).is_err());
    }
    for invalid in [
        Install {
            port: Some(80),
            ..enroll(&["alice"])
        },
        Install {
            streams: Some(4097),
            ..enroll(&["alice"])
        },
        Install {
            max_runs: Some(0),
            ..enroll(&["alice"])
        },
        Install {
            max_names: Some(32_768),
            ..enroll(&["alice", "bob"])
        },
    ] {
        assert!(plan(invalid, roles, &mut ids, None).is_err());
    }
}

#[test]
fn interrupted_journal_resumes_only_the_original_request_and_artifact() {
    let (mut ids, roles) = fixture();
    let mut journal = Journal::fresh(roles);
    let request = enroll(&["alice"]);
    journal.begin(Some(&request), &mut ids, SHA256).unwrap();
    let saved = serde_json::to_string(&journal).unwrap();
    let mut retry: Journal = serde_json::from_str(&saved).unwrap();
    for refused in [Some(enroll(&["bob"])), None] {
        assert!(retry.begin(refused.as_ref(), &mut ids, SHA256).is_err());
    }
    assert!(
        retry
            .begin(Some(&request), &mut ids, "different build")
            .is_err()
    );
    retry.begin(Some(&request), &mut ids, SHA256).unwrap();
    assert_eq!(serde_json::to_string(&retry).unwrap(), saved);
    let pending = retry.pending.take().unwrap();
    let proof = pending.proofs.values().next().unwrap();
    retry.installed = pending.next;
    assert!(!serde_json::to_string(&retry).unwrap().contains(proof));
}

#[test]
fn a_corrected_build_finishes_an_install_that_could_not_start() -> Result<()> {
    let (mut ids, roles) = fixture();
    let mut journal = Journal::fresh(roles);
    journal.begin(Some(&enroll(&["alice"])), &mut ids, SHA256)?;
    journal.installed = journal.pending.take().unwrap().next;
    journal.begin(Some(&enroll(&["bob"])), &mut ids, &"b".repeat(64))?;
    // Nothing was written before the handover. It rolls back instead.
    assert!(
        journal
            .begin(Some(&enroll(&["bob"])), &mut ids, &"c".repeat(64))
            .is_err()
    );
    journal.pending.as_mut().unwrap().stage = Stage::Ready;
    let fence = journal.fence()?;
    let machine = journal.owned().last().unwrap().machine.clone();
    journal.begin(Some(&enroll(&["bob"])), &mut ids, &"c".repeat(64))?;
    // The same change continues. Files from the broken build stay known.
    assert_eq!(journal.fence()?, fence);
    assert!(journal.owned().last().unwrap().machine == machine);
    let known: Vec<_> = journal.owned().map(|d| &d.sha256[..1]).collect();
    assert_eq!(known, [&SHA256[..1], "b", "c"]);
    Ok(())
}

#[test]
fn unsafe_or_recycled_roles_do_not_become_service_accounts() {
    let (mut ids, roles) = fixture();
    let (next, proofs) = plan(enroll(&["alice"]), roles, &mut ids, None).unwrap();
    let lines = ids.prepare(roles, Some(&next), true, &proofs).unwrap();
    assert_eq!(lines.len(), 4);
    assert!(lines.iter().all(|l| !l.contains("/home/")));
    assert!(ids.prepare(roles, Some(&next), false, &proofs).is_err());
    assert!(
        ids.prepare(roles, Some(&next), true, &BTreeMap::new())
            .is_err()
    );
    ids.groups
        .push_str(&format!("parcela-issuer:x:{}:alice\n", roles.issuer));
    assert!(ids.prepare(roles, Some(&next), true, &proofs).is_err());
    assert!(ids.roles().is_err());
}

/// No live manager or live passwd database. Run inside a disposable Linux
/// user, mount and network namespace with systemd's offline tools available.
#[test]
#[ignore = "isolated Linux namespace with systemd offline tools only"]
fn offline_systemd_identity_and_job_validation() {
    use std::{fs, os::unix::fs::PermissionsExt};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let option = format!("--root={}", root.display());
    fs::create_dir_all(root.join("etc/systemd/system")).unwrap();
    fs::write(root.join("etc/passwd"), PASSWD).unwrap();
    fs::write(root.join("etc/group"), GROUPS).unwrap();

    let (mut ids, roles) = fixture();
    let (machine, proofs) = plan(enroll(&["alice", "bob"]), roles, &mut ids, None).unwrap();
    let lines = ids.prepare(roles, Some(&machine), true, &proofs).unwrap();
    let created = Command::new("/usr/bin/systemd-sysusers")
        .env_clear()
        .args([&option, "--inline"])
        .args(&lines)
        .output()
        .unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let assigned = Identities::new(
        fs::read_to_string(root.join("etc/passwd")).unwrap(),
        fs::read_to_string(root.join("etc/group")).unwrap(),
    );
    assert!(
        assigned
            .prepare(roles, Some(&machine), false, &BTreeMap::new())
            .unwrap()
            .is_empty()
    );

    let mut input = vec![];
    for (path, unit) in systemd::units(&machine) {
        fs::write(root.join(path.trim_start_matches('/')), unit).unwrap();
        input.push(path);
    }
    let binary = root.join(EXECUTABLE.trim_start_matches('/'));
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(&binary, b"").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    for target in ["sysinit", "basic", "shutdown", "sockets", "multi-user"] {
        fs::write(
            root.join(format!("etc/systemd/system/{target}.target")),
            "[Unit]\nDescription=Offline target fixture\nDefaultDependencies=no\n",
        )
        .unwrap();
    }
    let checked = Command::new("/usr/bin/systemd-analyze")
        .env_clear()
        .args(["verify", &option, "--man=no", "--recursive-errors=no"])
        .args(&input)
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
}

#[test]
fn reassigned_groups_block_both_disable_and_uninstall_before_retirement() {
    let (mut ids, roles) = fixture();
    let (machine, _) = plan(enroll(&["alice", "bob"]), roles, &mut ids, None).unwrap();
    let mut disabled = machine.clone();
    disabled.accounts[1].enabled = false;
    let bob = &machine.accounts[1];
    let name = bob.proof_group();
    let gid = bob.proof_gid;

    for members in ["alice", "bob,alice"] {
        ids.groups = format!("{GROUPS}{name}:x:{gid}:{members}\n");
        assert!(ids.check_retirements(&machine, Some(&disabled)).is_err());
        assert!(ids.check_retirements(&machine, None).is_err());
    }
    ids.groups = format!("{GROUPS}unrelated:x:{gid}:\n");
    assert!(ids.check_retirements(&machine, None).is_err());
    for members in ["", "bob"] {
        ids.groups = format!("{GROUPS}{name}:x:{gid}:{members}\n");
        ids.check_retirements(&machine, Some(&disabled)).unwrap();
        ids.check_retirements(&machine, None).unwrap();
    }
    // Retrying a completed group deletion is harmless. A new primary user
    // of the old GID still prevents an earlier retirement from proceeding.
    ids.groups = GROUPS.into();
    ids.check_retirements(&machine, None).unwrap();
    ids.passwd = PASSWD.replace(":1200:", &format!(":{gid}:"));
    assert!(ids.check_retirements(&machine, None).is_err());
}

#[test]
fn revoked_group_is_not_reused_even_after_its_os_entry_disappears() {
    let (mut ids, roles) = fixture();
    let mut journal = Journal::fresh(roles);
    journal
        .begin(Some(&enroll(&["alice"])), &mut ids, SHA256)
        .unwrap();
    journal.installed = journal.pending.take().unwrap().next;
    let previous = journal.installed.as_ref().unwrap().machine.accounts[0].proof_gid;
    let disable = Install {
        disable: vec!["alice".into()],
        ..Default::default()
    };
    journal.begin(Some(&disable), &mut ids, SHA256).unwrap();
    journal.installed = journal.pending.take().unwrap().next;
    let (mut reassigned, _) = fixture();
    journal
        .begin(Some(&enroll(&["bob"])), &mut reassigned, SHA256)
        .unwrap();
    let current = &journal
        .pending
        .as_ref()
        .unwrap()
        .next
        .as_ref()
        .unwrap()
        .machine;
    assert_ne!(previous, current.account(1101).unwrap().proof_gid);
}

#[test]
fn one_request_cannot_reassign_a_missing_group_to_a_new_enrollment() -> Result<()> {
    let (mut ids, roles) = fixture();
    let mut journal = Journal::fresh(roles);
    journal.begin(Some(&enroll(&["alice"])), &mut ids, SHA256)?;
    journal.installed = journal.pending.take().unwrap().next;
    let former = journal
        .installed
        .as_ref()
        .unwrap()
        .machine
        .account(1100)?
        .proof_gid;
    let request = Install {
        disable: vec!["alice".into()],
        ..enroll(&["bob"])
    };
    let (mut accounts, _) = fixture();
    journal.begin(Some(&request), &mut accounts, SHA256)?;
    let after = &journal
        .pending
        .as_ref()
        .unwrap()
        .next
        .as_ref()
        .unwrap()
        .machine;
    assert_ne!(former, after.account(1101)?.proof_gid);
    assert!(after.account(1100).is_err());
    Ok(())
}

#[test]
fn rotation_is_an_explicit_standalone_operator_action() {
    let (mut ids, roles) = fixture();
    let mut journal = Journal::fresh(roles);
    let rotation = Install {
        rotate_intermediate: true,
        ..Default::default()
    };
    assert!(journal.begin(Some(&rotation), &mut ids, SHA256).is_err());
    journal
        .begin(Some(&enroll(&["alice"])), &mut ids, SHA256)
        .unwrap();
    journal.installed = journal.pending.take().unwrap().next;
    let combined = Install {
        rotate_intermediate: true,
        ..enroll(&["bob"])
    };
    assert!(journal.begin(Some(&combined), &mut ids, SHA256).is_err());
}

#[test]
fn maintenance_scope_covers_upgrades_removal_and_replaced_enrollments() -> Result<()> {
    use crate::machine::edge::maintenance::Scope;
    use std::collections::BTreeSet;
    let (mut ids, roles) = fixture();
    let mut base = Journal::fresh(roles);
    base.begin(Some(&enroll(&["alice", "bob"])), &mut ids, SHA256)?;
    assert!(base.fence()?.is_none());
    base.installed = base.pending.take().unwrap().next;
    let first = base.installed.as_ref().unwrap().machine.account(1100)?.id;
    let plan = |opts: Option<&Install>, digest: &str| -> Result<Journal> {
        let mut current = base.clone();
        current.begin(opts, &mut fixture().0, digest)?;
        Ok(current)
    };
    let no_change = Install::default();
    let limits = Install {
        streams: Some(23),
        ..enroll(&["alice"])
    };
    for options in [&no_change, &limits] {
        assert!(plan(Some(options), SHA256)?.fence()?.is_none());
    }
    let port = Install {
        port: Some(3444),
        ..Install::default()
    };
    let backend = Install {
        backend_first: Some(21654),
        ..Install::default()
    };
    let upgrade = plan(Some(&no_change), &"7".repeat(64))?;
    for change in [
        plan(None, SHA256)?,
        plan(Some(&port), SHA256)?,
        plan(Some(&backend), SHA256)?,
        upgrade.clone(),
    ] {
        let fence = change.fence()?.unwrap();
        let removing = change.pending.as_ref().unwrap().next.is_none();
        assert_eq!(
            fence.scope,
            if removing {
                Scope::Uninstall
            } else {
                Scope::Machine
            }
        );
        let resumed: Journal = serde_json::from_slice(&serde_json::to_vec(&change)?)?;
        assert_eq!(resumed.fence()?.unwrap(), fence);
    }
    assert_ne!(upgrade.fence()?, plan(None, SHA256)?.fence()?);
    let mut off = plan(
        Some(&Install {
            disable: vec!["alice".to_owned()],
            ..Install::default()
        }),
        SHA256,
    )?;
    let affected = Scope::Accounts(BTreeSet::from([first]));
    let mut boot = plan(Some(&no_change), SHA256)?;
    boot.pending
        .as_mut()
        .unwrap()
        .next
        .as_mut()
        .unwrap()
        .machine
        .accounts[0]
        .headless = true;
    assert_eq!(boot.fence()?.unwrap().scope, affected);
    assert_eq!(off.fence()?.unwrap().scope, affected);
    off.installed = off.pending.take().unwrap().next;
    let mut replacement = Install::default();
    replacement.reenroll.push("alice".to_owned());
    off.begin(Some(&replacement), &mut ids, SHA256)?;
    assert_eq!(off.fence()?.unwrap().scope, affected);
    Ok(())
}

#[test]
fn headless_is_an_explicit_account_capability_without_a_listener() -> Result<()> {
    let (mut ids, roles) = fixture();
    let (local, _) = plan(enroll(&["alice", "bob"]), roles, &mut ids, None)?;
    assert!(local.accounts.iter().all(|a| !a.headless));
    assert!(boot::names(&local).next().is_none());
    let selection = |options: &str| -> Result<Request> {
        Ok(serde_saphyr::from_str(&format!(
            "schema: 1\naccounts: [{{login: alice, {options}}}]\n"
        ))?)
    };
    assert!(
        selection("headless: true, enabled: false")?
            .apply(roles, &mut ids, Some(&local))
            .is_err()
    );
    let request = selection("headless: true")?;
    let selected = request.apply(roles, &mut ids, Some(&local));
    if !cfg!(feature = "native-headless") {
        assert!(
            selected
                .unwrap_err()
                .to_string()
                .contains("native-headless")
        );
        return Ok(());
    }
    let (machine, proofs) = selected?;
    let alice = machine.account(1100)?;
    assert_eq!(alice.id, local.account(1100)?.id);
    assert!(alice.headless && !alice.allow_lan && proofs.is_empty());
    assert_eq!(machine.account(1101)?, local.account(1101)?);
    assert_eq!(units(&machine), units(&local));
    assert_eq!(runtime(&machine), runtime(&local));
    let services = boot::documents(&machine);
    let name = alice.boot_service();
    assert_eq!(services.len(), 1);
    let (fragment, contents) = services.first_key_value().unwrap();
    assert_eq!(fragment, &format!("/etc/systemd/system/{name}"));
    assert_eq!(
        links(&machine)[&format!("/etc/systemd/system/multi-user.target.wants/{name}")],
        *fragment
    );
    // Before daemon-reload a selected unit can be absent. Afterwards
    // even an inactive service must have the expected owner and settings.
    let inactive = format!("Id={name}\nUser=1100\nActiveState=inactive\nFragmentPath={fragment}\n");
    let loaded = |show: &str| boot::verify_loaded(&Jobs::from_show(show), &machine);
    loaded(&inactive)?;
    assert!(loaded("").is_err());
    assert!(loaded(&format!("Id={name}\nActiveState=inactive\n")).is_err());
    assert!(loaded(&inactive.replace("User=1100", "User=0")).is_err());
    let abort = format!(
        "{inactive}DropInPaths=/usr/lib/systemd/system/service.d/10-timeout-abort.conf\nTimeoutStopFailureMode=abort\nWatchdogSignal={}\n",
        libc::SIGABRT
    );
    assert!(loaded(&abort).is_err());
    assert!(contents.lines().any(|line| line == "User=1100"));
    assert!(
        contents
            .lines()
            .any(|line| line == format!("ExecStart={EXECUTABLE} __agent --boot {}", alice.id))
    );
    for forbidden in [
        "Listen",
        "ExecStartPre",
        "/bin/sh",
        "SupplementaryGroups",
        "PAMName",
        "EnvironmentFile",
    ] {
        assert!(!contents.contains(forbidden));
    }
    let (same, _) = plan(enroll(&["alice"]), roles, &mut ids, Some(&machine))?;
    assert_eq!(same, machine);
    let (off, _) = selection("headless: false")?.apply(roles, &mut ids, Some(&machine))?;
    assert!(off.account(1100)?.enabled && !off.account(1100)?.headless);
    assert_eq!(boot::links(&off), boot::links(&local));
    let (off, _) = selection("enabled: false")?.apply(roles, &mut ids, Some(&machine))?;
    assert!(!off.accounts[0].headless);
    let (fresh, _) = selection("reenroll: true")?.apply(roles, &mut ids, Some(&off))?;
    assert!(!fresh.account(1100)?.headless);
    assert_ne!(fresh.account(1100)?.id, alice.id);
    Ok(())
}

#[cfg(feature = "native-headless")]
fn deployment(machine: &Machine) -> Deployment {
    Deployment {
        documents: documents(machine)
            .into_iter()
            .map(|(path, text)| (path, digest(text.as_bytes())))
            .collect(),
        machine: machine.clone(),
        sha256: SHA256.into(),
        fingerprint: String::new(),
    }
}

#[cfg(feature = "native-headless")]
#[test]
fn boot_changes_distinguish_removal_from_restart_and_skip_unaffected_agents() -> Result<()> {
    use serde_json::json;

    let (mut ids, roles) = fixture();
    let request: Request = serde_saphyr::from_str(
        "schema: 1\naccounts: [{login: alice, headless: true}, {login: bob, headless: true}]",
    )?;
    let (machine, _) = request.apply(roles, &mut ids, None)?;
    let old = deployment(&machine);
    let changes = |next: Option<&Deployment>| json!(boot::changes(&old, next));
    let change = |uid: u32, action: &str| {
        let name = format!("parcela-agent-{uid}.service");
        json!({
            "service": name, "action": action,
            "unit": format!("/etc/systemd/system/{name}"),
            "link": format!("/etc/systemd/system/multi-user.target.wants/{name}"),
        })
    };
    assert_eq!(changes(Some(&old)), json!([]));
    for selection in ["headless: false", "enabled: false"] {
        let request: Request = serde_saphyr::from_str(&format!(
            "schema: 1\naccounts: [{{login: alice, {selection}}}]"
        ))?;
        let (next, _) = request.apply(roles, &mut ids, Some(&machine))?;
        assert_eq!(
            changes(Some(&deployment(&next))),
            json!([change(1100, "remove")])
        );
    }
    let mut updated = old.clone();
    updated.documents.insert(
        "/etc/systemd/system/parcela-agent-1101.service".into(),
        digest(b"updated unit"),
    );
    assert_eq!(changes(Some(&updated)), json!([change(1101, "restart")]));
    updated.sha256 = digest(b"replacement");
    assert_eq!(
        changes(Some(&updated)),
        json!([change(1100, "restart"), change(1101, "restart")])
    );
    assert_eq!(
        changes(None),
        json!([change(1100, "remove"), change(1101, "remove")])
    );
    Ok(())
}

#[cfg(feature = "native-tailnet")]
mod tailnet;

#[cfg(not(feature = "native-tailnet"))]
#[test]
fn no_tailnet_permission_without_explicit_build_support() {
    for value in ["true", "false", "{names: services}"] {
        assert!(
            serde_saphyr::from_str::<Request>(&format!("schema: 1\ntailnet: {value}")).is_err()
        );
    }
}
