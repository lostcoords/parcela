//! Linux setup uses the system's own account database, sysusers and systemd.
pub(super) mod identities;
mod systemd;
pub(super) use systemd::*;

use super::{activation, files};
use crate::machine::policy::{self, Machine, admin_directory, admin_file};
use anyhow::{Context, Result, ensure};
use files::Documents;
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};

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

pub(super) fn check_host() -> Result<()> {
    admin_directory(Path::new("/run/systemd/system"))
        .context("native setup requires a running systemd Linux host")?;
    for name in ["systemctl", "systemd-sysusers", "groupdel"] {
        tool(name)?;
    }
    Ok(())
}

pub(super) fn documents(machine: &Machine) -> Documents {
    let mut docs = units(machine);
    docs.insert(TMPFILES.into(), runtime(machine));
    docs.extend(boot::documents(machine));
    docs
}

pub(super) fn prepare_paths() -> Result<()> {
    files::parents(Path::new("/etc/systemd/system"))?;
    files::parents(Path::new("/etc/tmpfiles.d"))
}

pub(super) fn before_policy(
    machine: &Machine,
    rotate: bool,
    restart: bool,
    reserved: bool,
) -> Result<bool> {
    let restart_both = restart || rotate && (!reserved || switching(machine)?);
    if rotate && !restart_both {
        // The edge refreshes cached leaves on the new policy revision. Wait
        // until new signing requests will reach the replacement issuer.
        control(&["restart", ISSUER_JOB])?;
        wait_for_issuer(machine)?;
    }
    Ok(restart_both)
}

pub(super) fn activate(
    machine: &Machine,
    restart: bool,
    start: bool,
    #[cfg(feature = "native-tailnet")] restart_edge: bool,
) -> Result<()> {
    #[cfg(not(feature = "native-tailnet"))]
    let restart_edge = false;
    finish_switch(machine)?;
    if restart || restart_edge || start || boot::names(machine).next().is_some() {
        verify_unit_paths()?;
        control(&["daemon-reload"])?;
        boot::verify_loaded(&Jobs::load(true)?, machine)?;
    }
    if restart {
        control(&["restart", ISSUER_JOB, EDGE_JOB])?;
    } else if restart_edge {
        // PID 1 retains both loopback sockets. A transport policy change
        // never requires stopping account supervisors or the signer.
        if start {
            control(&["start", ISSUER_JOB])?;
        }
        control(&["restart", EDGE_JOB])?;
    } else if start {
        control(&["start", ISSUER_JOB, EDGE_JOB])?;
    }
    wait_ready(machine)?;
    boot::start(machine)
}

pub(super) fn stop(jobs: &Jobs) -> Result<()> {
    let mut stop = vec!["stop"];
    stop.extend(JOBS.into_iter().filter(|unit| jobs.active(unit)));
    if stop.len() > 1 {
        control(&stop)?;
    }
    Ok(())
}

pub(super) fn removed() -> Result<()> {
    control(&["daemon-reload"])
}

#[cfg(test)]
mod tests;
