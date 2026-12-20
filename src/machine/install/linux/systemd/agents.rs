//! A boot agent belongs to one enrollment, even when a UID is later reused.
use super::{Jobs, control, socket_ready};
use crate::machine::policy::{Account, EXECUTABLE, Machine, POLICY};
use anyhow::{Context, Result, ensure};
use std::{fs, path::Path};

pub(super) fn accounts(machine: &Machine) -> impl Iterator<Item = &Account> {
    machine.accounts.iter().filter(|a| a.enabled && a.headless)
}

pub(super) fn names(machine: &Machine) -> impl Iterator<Item = String> {
    accounts(machine).map(Account::boot_service)
}

pub(super) fn service(a: &Account) -> String {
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
WatchdogSignal=SIGKILL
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

pub(super) fn ready(jobs: &Jobs, machine: &Machine) -> bool {
    accounts(machine).all(|a| {
        jobs.units
            .get(&a.boot_service())
            .is_some_and(|u| u.running && u.main_pid.is_some())
            && ["cli.sock", "data.sock"]
                .iter()
                .all(|file| socket_ready(&a.runtime().join(file).to_string_lossy(), a.uid))
    })
}

pub(super) fn start(machine: &Machine) -> Result<()> {
    let agents = names(machine).collect::<Vec<_>>();
    if agents.is_empty() {
        return Ok(());
    }
    let mut start = vec!["start"];
    start.extend(agents.iter().map(String::as_str));
    control(&start).context("start account boot services, inspect systemd and rerun install")?;
    ensure!(
        ready(&Jobs::load(true)?, machine),
        "user service unavailable at boot, check systemd and run parcela install again"
    );
    Ok(())
}
