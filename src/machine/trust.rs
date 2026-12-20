//! Explicit machine trust, independent from any checkout, agent or login
//! settings. Only a fixed, administrator-owned executable can mutate trust.
use super::policy::{ANCHOR, ARCHIVE, EXECUTABLE, admin_directory, admin_file};
use crate::ingress::issuer::Anchor;
use anyhow::{Context, Result, ensure};
use clap::{Args, ValueEnum};
use serde_json::{Value, json};
use std::{
    env,
    fs::{self, File},
    io::{self, BufRead, IsTerminal, Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[cfg(target_os = "macos")]
mod apple;
#[cfg(target_os = "macos")]
use apple::Store;
#[cfg(not(target_os = "macos"))]
mod linux;
#[cfg(not(target_os = "macos"))]
use linux::Store;

const STAGED: &str = "/opt/parcela/staging/parcela";
const SUDO: &str = "/usr/bin/sudo";
const MAX_BUNDLE: u64 = 16 * 1024 * 1024;

#[derive(Args, Clone, Debug)]
#[group(multiple = false)]
pub struct Trust {
    /// Print the current machine CA path without changing trust
    #[arg(long)]
    pub print: bool,
    /// Print the current machine CA as PEM without changing trust
    #[arg(long)]
    pub export: bool,
    /// Remove only the named Parcela root (64 lowercase SHA-256 hex digits)
    #[arg(long, value_name = "FINGERPRINT", value_parser = fingerprint)]
    pub remove: Option<String>,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Install,
    Remove,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Remove => "remove",
        }
    }
}

/// Hidden command immediately dispatched by the machine executable. No
/// caller-supplied command path, output directory or certificate bytes.
#[derive(Args, Clone, Debug)]
pub struct TrustAdmin {
    #[arg(value_enum)]
    action: Action,
    #[arg(value_parser = fingerprint)]
    fingerprint: String,
}

fn fingerprint(value: &str) -> Result<String, String> {
    if value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        Ok(value.to_owned())
    } else {
        Err("expected 64 lowercase SHA-256 hex digits".into())
    }
}

const TERMINAL_REQUIRED: &str = "run parcela trust directly in a terminal to approve system trust";

fn terminal() -> Result<()> {
    ensure!(
        env::var_os("PARCELA_NO_TRUST").is_none(),
        "trust changes are disabled by PARCELA_NO_TRUST"
    );
    ensure!(
        io::stdin().is_terminal() && io::stderr().is_terminal(),
        "{TERMINAL_REQUIRED}"
    );
    Ok(())
}

fn identity() -> (u32, u32) {
    // SAFETY: these calls take no arguments and cannot fail.
    unsafe { (libc::getuid(), libc::geteuid()) }
}

fn current() -> Result<Anchor> {
    Anchor::read(Path::new(ANCHOR), 0).context("inspect the administrator-installed Parcela CA")
}

/// Read-only current root inspection works without a terminal. Installation
/// and retirement require a fresh password challenge and explicit consent.
pub fn trust(args: Trust) -> Result<Value> {
    ensure!(
        [args.print, args.export, args.remove.is_some()]
            .into_iter()
            .filter(|v| *v)
            .count()
            <= 1,
        "choose one trust operation"
    );
    if args.print || args.export {
        let anchor = current()?;
        return Ok(if args.export {
            json!(anchor.pem())
        } else {
            json!(ANCHOR)
        });
    }
    terminal()?;
    let (uid, effective) = identity();
    ensure!(
        uid != 0 && uid == effective,
        "run parcela trust as the developer, without sudo"
    );
    let request = match args.remove {
        Some(digest) => TrustAdmin {
            action: Action::Remove,
            fingerprint: fingerprint(&digest).map_err(anyhow::Error::msg)?,
        },
        None => TrustAdmin {
            action: Action::Install,
            fingerprint: current()?.fingerprint(),
        },
    };
    let store = Store::system()?;
    request.anchor()?;
    let before = store.inspect(&request)?;
    if before.satisfied(request.action) {
        return Ok(store.report(&request, before, false));
    }

    let helper = executable(request.action)?;
    validate_sudo()?;
    eprintln!(
        "Parcela will {} a machine CA in {}.\nSHA-256  {}\nThis affects all users of the system trust store on this machine.",
        request.action.name(),
        store.label,
        request.fingerprint,
    );
    // -k alone still permits passwordless sudo rules. Ask for the exact same
    // command noninteractively first. Both input and stderr are non-terminals,
    // so even a passwordless rule can never pass the helper's terminal check.
    let probe = sudo()
        .arg("-n")
        .args(request.command(helper))
        .stdin(Stdio::null())
        .output()?;
    check_challenge(probe.status.code(), &probe.stderr, helper)?;
    let status = sudo()
        .args(request.command(helper))
        .stdin(Stdio::inherit())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .status()?;
    ensure!(
        status.success(),
        "system trust was not confirmed, inspect the CA and retry"
    );
    let after = store.inspect(&request)?;
    ensure!(
        after.satisfied(request.action),
        "system trust did not reach the requested state"
    );
    Ok(store.report(&request, after, after != before))
}

fn check_challenge(code: Option<i32>, message: &[u8], helper: &str) -> Result<()> {
    if code == Some(1)
        && matches!(
            message,
            b"sudo: a password is required\n" | b"sudo-rs: a password is required\n"
        )
    {
        return Ok(());
    }
    // Reaching the helper's terminal check means sudo ran it without a password.
    if String::from_utf8_lossy(message).contains(TERMINAL_REQUIRED) {
        anyhow::bail!(
            "sudo ran the trust helper without a password. Ask your administrator to require a password for `{helper} _trust` (check NOPASSWD rules), then retry as your regular user"
        );
    }
    anyhow::bail!(
        "could not verify that sudo requires a fresh password for `{helper} _trust`. Check your permissions with `sudo -l`"
    )
}

fn sudo() -> Command {
    let mut command = system_command(SUDO);
    command.arg("-k");
    command
}

fn validate_sudo() -> Result<()> {
    let path = Path::new(SUDO);
    admin_directory(path.parent().context("invalid sudo directory")?)?;
    let m = fs::symlink_metadata(path)?;
    ensure!(
        m.is_file()
            && m.uid() == 0
            && m.nlink() == 1
            && m.mode() & 0o6022 == 0o4000
            && m.mode() & 0o111 != 0,
        "a protected system sudo executable is required"
    );
    Ok(())
}

fn protected_executable(path: &Path) -> Result<()> {
    let metadata = admin_file(path)?.metadata()?;
    ensure!(
        metadata.mode() & 0o111 != 0,
        "expected an executable at {}",
        path.display()
    );
    Ok(())
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn executable(action: Action) -> Result<&'static str> {
    let path = if action == Action::Remove && !exists(Path::new(EXECUTABLE))? {
        STAGED
    } else {
        EXECUTABLE
    };
    protected_executable(Path::new(path)).with_context(|| {
        format!("stage a verified administrator-owned Parcela release at {path}")
    })?;
    Ok(path)
}

impl TrustAdmin {
    fn anchor(&self) -> Result<Anchor> {
        let archived = Path::new(ARCHIVE).join(format!("{}.crt", self.fingerprint));
        let anchor = if self.action == Action::Remove && exists(&archived)? {
            Anchor::read(&archived, 0)?
        } else {
            current()?
        };
        ensure!(
            anchor.fingerprint() == self.fingerprint,
            "CA fingerprint does not match the selected installation"
        );
        if self.action == Action::Install {
            let pem = pem::parse(anchor.pem())?;
            let (_, cert) = x509_parser::parse_x509_certificate(pem.contents())
                .map_err(|_| anyhow::anyhow!("invalid machine CA"))?;
            ensure!(cert.validity().is_valid(), "CA outside its validity period");
        }
        Ok(anchor)
    }

    fn command<'a>(&'a self, helper: &'a str) -> [&'a str; 5] {
        [
            "--",
            helper,
            "_trust",
            self.action.name(),
            &self.fingerprint,
        ]
    }

    fn confirm(&self) -> Result<()> {
        let suffix = &self.fingerprint[52..];
        eprint!(
            "To {} CA {}, enter its final 12 digits ({suffix}) and press Enter  ",
            self.action.name(),
            self.fingerprint
        );
        io::stderr().flush()?;
        let mut reply = String::new();
        io::stdin().lock().take(32).read_line(&mut reply)?;
        ensure!(
            reply.ends_with('\n') && reply.trim() == suffix,
            "trust change canceled"
        );
        Ok(())
    }
}

/// Do not dispatch this command through developer configuration or an agent.
pub fn apply_trust(request: TrustAdmin) -> Result<Value> {
    terminal()?;
    ensure!(identity() == (0, 0), "administrator approval required");
    let helper = executable(request.action)?;
    ensure!(
        env::current_exe()? == Path::new(helper)
            && env::var("SUDO_UID")
                .ok()
                .and_then(|uid| uid.parse::<u32>().ok())
                .is_some_and(|uid| uid != 0)
            && env::var("SUDO_COMMAND").ok().as_deref()
                == Some(&request.command(helper)[1..].join(" ")),
        "use parcela trust in an owner terminal"
    );
    request.anchor()?;
    request.confirm()?;
    Store::system()?.apply(&request)
}

fn system_command(tool: &str) -> Command {
    let mut command = Command::new(tool);
    command
        .current_dir("/")
        .env_clear()
        .env("LC_ALL", "C")
        .env("PATH", "/usr/sbin:/usr/bin")
        .env("P11_KIT_NO_USER_CONFIG", "1");
    command
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct State {
    managed: bool,
    trusted: bool,
}

impl State {
    fn satisfied(self, action: Action) -> bool {
        match action {
            Action::Install => self.trusted,
            Action::Remove => !self.managed && !self.trusted,
        }
    }
}

impl Store {
    fn report(self, request: &TrustAdmin, state: State, changed: bool) -> Value {
        json!({
            "store": self.label, "fingerprint": request.fingerprint,
            "trusted": state.trusted, "managed": state.managed, "changed": changed,
        })
    }
}

/// Checks the OS administrator TLS store only. A browser or a custom client may use
/// another trust database.
pub fn trusted(fingerprint_sha256: &str) -> Result<bool> {
    let digest = fingerprint(fingerprint_sha256).map_err(anyhow::Error::msg)?;
    Store::system()?.contains(&digest)
}

#[cfg(test)]
mod tests;
