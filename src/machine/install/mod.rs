//! Operator-only provisioning. This module never reads a project, a user's
//! settings, a shell profile or a candidate service command from the caller.
use super::policy::Machine;
use anyhow::Result;
use clap::Args;
use serde_json::Value;
use std::{net::TcpListener, path::PathBuf};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod activation;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod activity;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) use activity::ActiveRuns;
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
mod enrollment;
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub(super) use enrollment::worker as enroll_tailnet_worker;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod files;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod journal;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(all(test, target_os = "linux"))]
#[path = "macos/launchd/report.rs"]
mod launchd_report;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "macos")]
pub(crate) use macos::{edge_policy, identities::verify_roles, wait_for_policy};
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod plan;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod provision;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod retirement;

#[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
mod review;

#[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
pub(super) fn review_uid() -> anyhow::Result<u32> {
    platform::identities::Identities::load()?.review_uid()
}

/// On macOS current_exe preserves the invoked symlink. Only accept our
/// declared CLI link, after verifying its protected parents, owner and exact
/// target. The caller still compares the open target to the running image.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn invocation() -> Result<PathBuf> {
    let path = std::env::current_exe()?;
    #[cfg(target_os = "macos")]
    if path == std::path::Path::new(files::LINK) {
        anyhow::ensure!(
            files::linked(&path, super::policy::EXECUTABLE)?,
            "missing installed CLI link"
        );
        return Ok(super::policy::EXECUTABLE.into());
    }
    Ok(path)
}

#[derive(Args, Default)]
pub struct Install {
    /// Preview the changes without writes. If active runs block the plan,
    /// show the affected logins and exit with an error.
    #[arg(long)]
    plan: bool,
    /// Enroll one embedded device after installation. Reads a single-use auth
    /// key from protected root stdin once. Use --policy separately for access.
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    #[arg(long, conflicts_with_all = [
        "policy", "account", "disable", "reenroll", "port", "https_443", "backend_first",
        "backend_last", "streams", "max_runs", "max_names", "rotate_intermediate"
    ])]
    enroll_tailnet: bool,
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
    /// Also answer on loopback TCP 443, so local addresses need no port.
    /// The main port keeps working. Set false to leave 443 to another program.
    #[arg(long = "https-443", alias = "dashboard-443", action = clap::ArgAction::Set)]
    https_443: Option<bool>,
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
    /// Linux native-headless builds support accounts[].headless for boot startup only.
    #[cfg_attr(
        all(
            target_os = "linux",
            target_arch = "x86_64",
            feature = "native-review",
            not(feature = "native-review-vm")
        ),
        doc = " Linux native-review accepts tailnet.review for a read-only inbox with operator domains. Guest execution is disabled."
    )]
    #[cfg_attr(
        all(
            target_os = "linux",
            target_arch = "x86_64",
            feature = "native-review-vm"
        ),
        doc = " Review VM policy requires the isolated installation test. Ordinary builds allow only a read-only private inbox."
    )]
    #[arg(long, value_name = "FILE")]
    policy: Option<PathBuf>,
}

#[derive(Args, Default)]
pub struct Uninstall {
    /// After an uncertain logout or interrupted enrollment, attest to the
    /// exact device name independently removed by the tailnet administrator.
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    #[arg(long, value_name = "NAME")]
    confirm_removed_device: Option<String>,
    /// Preview affected services, identities, paths and retained state.
    /// Active runs block removal and the plan reports their owners.
    #[arg(long)]
    plan: bool,
}

pub fn install(opts: Install, on_change: impl FnOnce(&Value) -> Result<()>) -> Result<Value> {
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    if opts.enroll_tailnet {
        return enrollment::operator(opts.plan);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return provision::reconcile(provision::Operation::Install(&opts), on_change);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (opts, on_change);
        anyhow::bail!(
            "native installation requires a supported systemd Linux or launchd macOS host"
        )
    }
}

pub fn uninstall(opts: Uninstall, on_change: impl FnOnce(&Value) -> Result<()>) -> Result<Value> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return provision::reconcile(provision::Operation::Uninstall(&opts), on_change);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (opts, on_change);
        anyhow::bail!("native removal requires a supported systemd Linux or launchd macOS host")
    }
}

/// Only the machine socket manager can supply listeners. Never bind a
/// substitute port when activation fails or coverage is incomplete.
pub fn listeners(machine: &Machine) -> Result<Vec<TcpListener>> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return activation::listeners(machine);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = machine;
        anyhow::bail!("native listener activation is unavailable on this platform")
    }
}
