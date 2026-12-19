//! A boot agent belongs to one enrollment, even when a UID is later reused.
//! Its unit files and enablement links follow the same journal as the edge.
use super::{Jobs, UNITS, control, files, socket_ready, verify_paths};
use crate::machine::{
    install::journal::Deployment,
    policy::{Account, EXECUTABLE, Machine, POLICY},
};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeSet, fs, path::Path};

fn accounts(machine: &Machine) -> impl Iterator<Item = &Account> {
    machine.accounts.iter().filter(|a| a.enabled && a.headless)
}

pub fn names(machine: &Machine) -> impl Iterator<Item = String> {
    accounts(machine).map(Account::boot_service)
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
    accounts(machine)
        .map(|account| {
            (
                format!("{UNITS}/{}", account.boot_service()),
                service(account),
            )
        })
        .collect()
}

fn service(a: &Account) -> String {
    // The supervisor owns project shutdown. Restarting only the agent
    // must leave a registered supervisor and its children available for
    // reattachment. Administrative changes first fence active runs.
    format!(
        "[Unit]
Description=Parcela account agent for UID {uid}
After=systemd-tmpfiles-setup.service parcela-edge.service
ConditionPathExists={POLICY}
ConditionPathExists=!{switch}

[Service]
Type=notify
NotifyAccess=main
User={uid}
WorkingDirectory=/
UMask=0077
ExecStart={EXECUTABLE} __agent --boot {id}
Environment=PATH=/usr/local/bin:/usr/bin:/bin LANG=C.UTF-8
UnsetEnvironment=DISPLAY WAYLAND_DISPLAY XAUTHORITY DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR SSH_AUTH_SOCK SSH_CONNECTION SSH_TTY BASH_ENV ENV
StandardInput=null
StandardOutput=null
StandardError=journal
Restart=always
RestartSec=1
TimeoutStartSec=15
KillMode=process
NoNewPrivileges=yes
CapabilityBoundingSet=
PrivateDevices=yes
ProtectControlGroups=yes
ProtectKernelModules=yes
ProtectKernelTunables=yes

[Install]
WantedBy=multi-user.target
",
        uid=a.uid,
        id=a.id,
        switch=super::SWITCH,
    )
}

/// The cold-start identity proof reads the kernel's unified systemd path.
/// Check this before committing to any boot job, including in a dry run.
/// Removal and on-demand accounts must also work on an older hierarchy.
pub fn require_hierarchy(machine: &Machine) -> Result<()> {
    if accounts(machine).next().is_some() {
        ensure!(
            Path::new("/sys/fs/cgroup/cgroup.controllers").is_file()
                && fs::read_to_string("/proc/1/cgroup")?
                    .lines()
                    .any(|s| s.starts_with("0::/")),
            "headless account services require unified cgroup v2"
        );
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
        let path = format!("{UNITS}/{name}");
        let owner = owned
            .iter()
            .find_map(|d| accounts(&d.machine).find(|account| account.boot_service() == name));
        ensure!(
            !unit.overrides
                && (unit.path.is_empty() && !unit.active || owner.is_some() && unit.path == path),
            "unmanaged account service or override for {name}"
        );
        if unit.active {
            let a = owner.context("active account service has no enrollment")?;
            ensure!(
                unit.user == a.uid.to_string(),
                "unexpected login for {name}"
            );
            if let Some(pid) = unit.main_pid {
                let command = fs::read(format!("/proc/{pid}/cmdline"))?;
                ensure!(
                    command == format!("{EXECUTABLE}\0__agent\0--boot\0{}\0", a.id).as_bytes(),
                    "unexpected running process for {name}"
                );
            }
        }
    }
    Ok(ready(jobs, machine))
}

fn ready(jobs: &Jobs, machine: &Machine) -> bool {
    accounts(machine).all(|a| {
        jobs.units
            .get(&a.boot_service())
            .is_some_and(|u| u.running && u.main_pid.is_some())
            && ["cli.sock", "data.sock"]
                .iter()
                .all(|file| socket_ready(&a.runtime().join(file).to_string_lossy(), a.uid))
    })
}

/// Disable boot activation before stopping a retired account. A retry
/// accepts missing files only after checking every surviving byte.
pub fn deactivate(previous: &Deployment, next: Option<&Deployment>, jobs: &Jobs) -> Result<()> {
    let mut removed = false;
    for name in names(&previous.machine) {
        let path = format!("{UNITS}/{name}");
        let retire = next.is_none_or(|n| !n.documents.contains_key(&path));
        let replace = next.is_some_and(|n| {
            n.sha256 != previous.sha256
                || n.machine.local != previous.machine.local
                || n.documents.get(&path) != previous.documents.get(&path)
        });
        if retire {
            files::remove(Path::new(&link(&name)))?;
        }
        if (retire || replace) && jobs.active(&name) {
            control(&["stop", &name])?;
        }
        // Full uninstall removes every fragment after stopping the edge.
        if retire && next.is_some() {
            files::remove(Path::new(&path))?;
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
    let mut start = vec!["start"];
    start.extend(units.iter().map(String::as_str));
    control(&start).context("start account boot services, inspect systemd and rerun install")?;
    ensure!(
        ready(&Jobs::load(true)?, machine),
        "boot agent unavailable, inspect systemd and rerun install"
    );
    Ok(())
}
