//! Operator-only provisioning. This module never reads a project, a user's
//! settings, a shell profile or a candidate service command from the caller.
use super::policy::Machine;
use anyhow::Result;
use clap::Args;
use serde_json::Value;
use std::{net::TcpListener, path::PathBuf};

#[cfg(target_os = "linux")]
mod activation;
#[cfg(target_os = "linux")]
mod files;
#[cfg(target_os = "linux")]
mod journal;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "linux")]
mod plan;
#[cfg(target_os = "linux")]
mod provision;

#[derive(Args, Default)]
pub struct Install {
    /// Show the preflight and planned changes without writing anything.
    #[arg(long)]
    plan: bool,
    /// Enroll a local login (or LOGIN=ALIAS). Repeat to enroll multiple users.
    #[arg(long, value_name = "LOGIN")]
    account: Vec<String>,
    /// Revoke an enrollment. Its private state is retained and locked.
    #[arg(long, value_name = "LOGIN")]
    disable: Vec<String>,
    /// Replace a disabled enrollment with a new identity, proof and empty state.
    #[arg(long, value_name = "LOGIN")]
    reenroll: Vec<String>,
    /// Exact loopback HTTPS on both address families (443 or >=1024).
    #[arg(long)]
    port: Option<u16>,
    /// First port available for supervised backends, inclusive.
    #[arg(long)]
    backend_first: Option<u16>,
    /// Last port available for supervised backends, inclusive.
    #[arg(long)]
    backend_last: Option<u16>,
    /// Concurrent request limit for each selected account.
    #[arg(long)]
    streams: Option<usize>,
    /// Concurrent run limit for each selected account.
    #[arg(long)]
    max_runs: Option<usize>,
    /// Name reservation limit for each selected account.
    #[arg(long)]
    max_names: Option<usize>,
    /// Renew the local intermediate and restart the signer. The root CA stays the same.
    #[arg(long)]
    rotate_intermediate: bool,
    /// Apply a root-owned declarative policy from this absolute path.
    #[arg(long, value_name = "FILE")]
    policy: Option<PathBuf>,
}

#[derive(Args, Default)]
pub struct Uninstall {
    /// Show affected units, identities, paths and retained state without writes.
    #[arg(long)]
    plan: bool,
}

pub fn install(opts: Install) -> Result<Value> {
    #[cfg(target_os = "linux")]
    return provision::reconcile(Some(&opts), opts.plan);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = opts;
        anyhow::bail!("native installation requires a verified systemd Linux host")
    }
}

pub fn uninstall(opts: Uninstall) -> Result<Value> {
    #[cfg(target_os = "linux")]
    return provision::reconcile(None, opts.plan);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = opts;
        anyhow::bail!("native removal requires a verified systemd Linux host")
    }
}

/// Only the machine socket manager can supply listeners. Never bind a
/// substitute port when activation fails or coverage is incomplete.
pub fn listeners(machine: &Machine) -> Result<[TcpListener; 2]> {
    #[cfg(target_os = "linux")]
    return activation::listeners(machine);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = machine;
        anyhow::bail!("native listener activation is unavailable on this platform")
    }
}
