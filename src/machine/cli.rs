//! Candidate command surface. Development builds select this entry point at
//! compile time. Nothing here discovers a legacy profile or starts Caddy.
use super::{edge, install, ipc, policy, trust};
use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use serde_json::Value;

#[derive(Parser)]
#[command(name="parcela",version=concat!(env!("CARGO_PKG_VERSION"),"-native.1"),about="Run a checkout on its own private HTTPS origin")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Provision the installation and enroll accounts as administrator.
    Install(install::Install),
    /// Remove the machine services and retain account data.
    Uninstall(install::Uninstall),
    /// Inspect the installation CA or approve trust at a system password prompt.
    Trust(trust::Trust),
    #[command(name = "_trust", hide = true)]
    TrustAdmin(trust::TrustAdmin),
    #[command(name = "__edge", hide = true)]
    Edge,
    #[command(name = "__issuer", hide = true)]
    Issuer,
}

fn service(future: impl Future<Output = Result<()>>) -> Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(32)
        .enable_all()
        .build()?
        .block_on(future)
}

fn output(value: Value) -> Result<()> {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let text = match value {
        Value::String(text) => text,
        other => serde_json::to_string_pretty(&other)?,
    };
    out.write_all(text.as_bytes())?;
    if !text.ends_with('\n') {
        out.write_all(b"\n")?;
    }
    Ok(())
}

fn run() -> Result<()> {
    match Cli::parse().command {
        Command::Install(args) => output(install::install(args)?),
        Command::Uninstall(args) => output(install::uninstall(args)?),
        Command::Trust(args) => output(trust::trust(args)?),
        Command::TrustAdmin(args) => output(trust::apply_trust(args)?),
        role @ (Command::Edge | Command::Issuer) => {
            ensure!(
                ipc::uid() != 0,
                "services require their dedicated unprivileged accounts"
            );
            policy::require_installed_executable()?;
            if matches!(role, Command::Edge) {
                service(edge::run())
            } else {
                service(edge::issuer())
            }
        }
    }
}

pub fn main() {
    if let Err(error) = run() {
        eprintln!("parcela: {error:#}");
        std::process::exit(1)
    }
}
