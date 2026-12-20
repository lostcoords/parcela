//! Optional boot services follow the installation journal. They never
//! participate in the socket handover or local HTTPS readiness checks.
#[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
use super::review;
use super::{Jobs, UNITS, Unit, agents, control, files, verify_paths};
use crate::machine::{
    install::journal::Deployment,
    policy::{EXECUTABLE, Machine},
};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeSet, fs, path::Path};

pub fn is_job(name: &str) -> bool {
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    if name == review::JOB {
        return true;
    }
    name.starts_with("parcela-agent-")
}

pub fn names(machine: &Machine) -> impl Iterator<Item = String> {
    let names = agents::names(machine);
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    let names = names.chain(machine.review().map(|_| review::JOB.to_owned()));
    names
}

fn link(name: &str) -> String {
    format!("{UNITS}/multi-user.target.wants/{name}")
}

pub fn links(machine: &Machine) -> files::Links {
    names(machine)
        .map(|name| (link(&name), format!("{UNITS}/{name}")))
        .collect()
}

pub fn documents(machine: &Machine) -> files::Documents {
    let docs = agents::accounts(machine).map(|account| {
        (
            format!("{UNITS}/{}", account.boot_service()),
            agents::service(account),
        )
    });
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    let docs = docs.chain(machine.review().map(|r| {
        (
            format!("{UNITS}/{}", review::JOB),
            review::service(machine, r),
        )
    }));
    docs.collect()
}

struct Owner {
    uid: u32,
    gid: Option<u32>,
    command: String,
}

fn owner(machine: &Machine, name: &str) -> Option<Owner> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    if name == review::JOB {
        let uid = machine.review()?.uid;
        return Some(Owner {
            uid,
            gid: Some(uid),
            command: format!("{EXECUTABLE}\0__review\0"),
        });
    }
    agents::accounts(machine)
        .find(|a| a.boot_service() == name)
        .map(|a| Owner {
            uid: a.uid,
            gid: None,
            command: format!("{EXECUTABLE}\0__agent\0--boot\0{}\0", a.id),
        })
}

fn check_unit(unit: &Unit, name: &str, owner: Option<Owner>) -> Result<()> {
    let live = unit.active || unit.main_pid.is_some();
    ensure!(
        !unit.overrides
            && (unit.path.is_empty() && !live
                || owner.is_some() && unit.path == format!("{UNITS}/{name}")),
        "unmanaged boot service or override for {name}"
    );
    if live || !unit.path.is_empty() {
        let owner = owner.context("boot service has no enrollment")?;
        ensure!(
            unit.user == owner.uid.to_string()
                && owner.gid.is_none_or(|gid| unit.group == gid.to_string()),
            "unexpected login for {name}"
        );
        if let Some(pid) = unit.main_pid {
            let command = fs::read(format!("/proc/{pid}/cmdline"))?;
            ensure!(
                command == owner.command.as_bytes(),
                "unexpected running process for {name}"
            );
        }
    }
    Ok(())
}

/// Preflight permits absent fragments. After daemon-reload systemd must
/// have loaded every selected service, including its effective drop-ins.
pub fn verify_loaded(jobs: &Jobs, machine: &Machine) -> Result<()> {
    for name in names(machine) {
        let unit = jobs
            .units
            .get(&name)
            .filter(|unit| !unit.path.is_empty())
            .with_context(|| format!("systemd did not load {name}"))?;
        check_unit(unit, &name, owner(machine, &name))?;
    }
    Ok(())
}

/// Check all old and new names before stopping, claiming, or deleting any
/// of them. A stale loaded unit can outlive its fragment on disk.
pub fn preflight(jobs: &Jobs, owned: &[Deployment], machine: &Machine) -> Result<bool> {
    let mut units = names(machine).collect::<BTreeSet<_>>();
    units.extend(owned.iter().flat_map(|d| names(&d.machine)));
    if units.is_empty() {
        return Ok(true);
    }
    verify_paths(&units)?;
    for name in units {
        let Some(unit) = jobs.units.get(&name) else {
            continue;
        };
        check_unit(
            unit,
            &name,
            owned.iter().find_map(|d| owner(&d.machine, &name)),
        )?;
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    if machine.review().is_some() && !jobs.active(review::JOB) {
        return Ok(false);
    }
    Ok(agents::ready(jobs, machine))
}

#[derive(PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Remove,
    Restart,
}

#[derive(serde::Serialize)]
pub struct Change {
    service: String,
    action: Action,
    unit: String,
    link: String,
}

/// Derive the whole transition from the journal, even when a retry finds
/// the old link or unit already gone.
pub fn changes(previous: &Deployment, next: Option<&Deployment>) -> Vec<Change> {
    let mut changes = Vec::new();
    for service in names(&previous.machine) {
        let unit = format!("{UNITS}/{service}");
        let action = if next.is_none_or(|n| !n.documents.contains_key(&unit)) {
            Action::Remove
        } else if next.is_some_and(|n| {
            #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
            if service == review::JOB && n.machine.review() != previous.machine.review() {
                // A replacement grant or settings pin must take effect
                // even when the systemd fragment itself is unchanged.
                return true;
            }
            n.sha256 != previous.sha256
                || n.machine.local != previous.machine.local
                || n.documents.get(&unit) != previous.documents.get(&unit)
        }) {
            Action::Restart
        } else {
            continue;
        };
        changes.push(Change {
            link: link(&service),
            service,
            action,
            unit,
        });
    }
    changes
}

/// Disable boot activation before stopping a retired service. A retry
/// accepts missing files only after checking every surviving byte.
pub fn deactivate(previous: &Deployment, next: Option<&Deployment>, jobs: &Jobs) -> Result<()> {
    let mut removed = false;
    for change in changes(previous, next) {
        if change.action == Action::Remove {
            files::remove(Path::new(&change.link))?;
        }
        // A service may be stopping or in a restart delay. Wait for the
        // manager to finish the whole stop before retiring its directory.
        if jobs
            .units
            .get(&change.service)
            .is_some_and(|job| !job.path.is_empty())
        {
            control(&["stop", &change.service])?;
        }
        // Full uninstall removes every fragment after stopping the edge.
        if change.action == Action::Remove && next.is_some() {
            files::remove(Path::new(&change.unit))?;
            removed = true;
        }
    }
    if removed {
        control(&["daemon-reload"])?;
    }
    Ok(())
}

pub fn start(machine: &Machine) -> Result<()> {
    let units = names(machine).collect::<BTreeSet<_>>();
    if units.is_empty() {
        return Ok(());
    }
    verify_paths(&units)?;
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    if machine.review().is_some() && control(&["start", review::JOB]).is_err() {
        eprintln!(
            "Could not start {}. Inspect systemd and rerun install to restore the review inbox.",
            review::JOB
        );
    }
    agents::start(machine)
}

#[cfg(all(
    test,
    target_os = "linux",
    target_arch = "x86_64",
    feature = "native-review"
))]
#[test]
fn loaded_review_requires_the_owned_fragment_identity_and_command() {
    let name = review::JOB;
    let login = || {
        Some(Owner {
            uid: 888,
            gid: Some(888),
            command: format!("{EXECUTABLE}\0__review\0"),
        })
    };
    let mut unit = super::parse_units(&format!(
        "Id={name}\nFragmentPath={UNITS}/{name}\nUser=888\nGroup=888\nActiveState=activating\n"
    ))
    .remove(name)
    .unwrap();
    assert!(check_unit(&unit, name, None).is_err());
    check_unit(&unit, name, login()).unwrap();
    unit.overrides = true;
    assert!(check_unit(&unit, name, login()).is_err());
    unit.overrides = false;
    unit.group = "0".into();
    assert!(check_unit(&unit, name, login()).is_err());
    unit.group = "888".into();
    unit.user = "0".into();
    assert!(check_unit(&unit, name, login()).is_err());
    unit.user = "888".into();
    unit.main_pid = Some(std::process::id());
    assert!(check_unit(&unit, name, login()).is_err());
    unit.main_pid = None;
    unit.path = format!("/usr/lib/systemd/system/{name}");
    assert!(check_unit(&unit, name, login()).is_err());
}
