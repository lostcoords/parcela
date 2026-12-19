//! Explicit machine trust, independent from any checkout, agent or login
//! settings. Only a fixed, administrator-owned executable can mutate trust.
use super::policy::{ANCHOR, EXECUTABLE, admin_directory, admin_file};
use crate::ingress::issuer::Anchor;
use anyhow::{Context, Result, ensure};
use clap::{Args, ValueEnum};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{self, BufRead, IsTerminal, Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const ARCHIVE: &str = "/etc/parcela/anchors";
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

fn terminal() -> Result<()> {
    ensure!(
        env::var_os("PARCELA_NO_TRUST").is_none(),
        "trust changes are disabled by PARCELA_NO_TRUST"
    );
    ensure!(
        io::stdin().is_terminal() && io::stderr().is_terminal(),
        "run parcela trust directly in a terminal to approve system trust"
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
    ensure!(
        probe.status.code() == Some(1) && password_required(&probe.stderr),
        "system trust requires sudo with a fresh password challenge for this operation"
    );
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

fn password_required(message: &[u8]) -> bool {
    matches!(
        message,
        b"sudo: a password is required\n" | b"sudo-rs: a password is required\n"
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

#[derive(Clone, Copy)]
struct Store {
    label: &'static str,
    sources: &'static str,
    bundle: &'static str,
    update: &'static str,
    args: &'static [&'static str],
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

const STORES: [Store; 3] = [
    Store {
        label: "Arch Linux system trust",
        sources: "/etc/ca-certificates/trust-source/anchors",
        bundle: "/etc/ca-certificates/extracted/tls-ca-bundle.pem",
        update: "/usr/bin/update-ca-trust",
        args: &["extract"],
    },
    Store {
        label: "Red Hat system trust",
        sources: "/etc/pki/ca-trust/source/anchors",
        bundle: "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
        update: "/usr/bin/update-ca-trust",
        args: &["extract"],
    },
    Store {
        label: "Debian system trust",
        sources: "/usr/local/share/ca-certificates",
        bundle: "/etc/ssl/certs/ca-certificates.crt",
        update: "/usr/sbin/update-ca-certificates",
        args: &[],
    },
];

impl Store {
    fn system() -> Result<Self> {
        ensure!(
            cfg!(target_os = "linux"),
            "system trust is unavailable on this platform"
        );
        let mut selected = None;
        for store in STORES {
            if exists(Path::new(store.update))? && exists(Path::new(store.sources))? {
                ensure!(selected.is_none(), "ambiguous system CA store");
                selected = Some(store);
            }
        }
        let store = selected.context("no supported system CA store, use parcela trust --export")?;
        admin_directory(Path::new(store.sources))?;
        protected_executable(Path::new(store.update))?;
        Ok(store)
    }

    fn source(self, digest: &str) -> PathBuf {
        Path::new(self.sources).join(format!("parcela-{digest}.crt"))
    }

    fn inspect(self, request: &TrustAdmin) -> Result<State> {
        let path = self.source(&request.fingerprint);
        let managed = exists(&path)?;
        if managed {
            ensure!(
                Anchor::read(&path, 0)?.fingerprint() == request.fingerprint,
                "the trust source contains a different certificate"
            );
        }
        Ok(State {
            managed,
            trusted: self.contains(&request.fingerprint)?,
        })
    }

    fn contains(self, digest: &str) -> Result<bool> {
        let mut bytes = Vec::new();
        admin_file(Path::new(self.bundle))?
            .take(MAX_BUNDLE + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_BUNDLE,
            "system certificate bundle is too large"
        );
        let certs = pem::parse_many(bytes)?;
        ensure!(
            !certs.is_empty() && certs.iter().all(|cert| cert.tag() == "CERTIFICATE"),
            "unrecognized system CA bundle"
        );
        Ok(certs.iter().any(|cert| {
            let hash: String = Sha256::digest(cert.contents())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            hash == digest
        }))
    }

    fn report(self, request: &TrustAdmin, state: State, changed: bool) -> Value {
        json!({
            "store": self.label, "fingerprint": request.fingerprint,
            "trusted": state.trusted, "managed": state.managed, "changed": changed,
        })
    }

    fn apply(self, request: &TrustAdmin) -> Result<Value> {
        ensure!(identity() == (0, 0), "administrator approval required");
        let dir = Path::new(self.sources);
        admin_directory(dir)?;
        let lock = File::open(dir)?;
        lock.try_lock().context("another trust update is active")?;
        let anchor = request.anchor()?;
        let before = self.inspect(request)?;
        if before.satisfied(request.action) {
            return Ok(self.report(request, before, false));
        }
        protected_executable(Path::new(self.update))?;
        let path = self.source(&request.fingerprint);
        match request.action {
            Action::Install => anchor.write(&path)?,
            Action::Remove if before.managed => {
                Anchor::remove_matching(&path, &request.fingerprint)?
            }
            Action::Remove => (),
        }
        // Re-running after interruption reconciles the source and extracted
        // bundle. Never erase an external copy, even of the very same root.
        let result = self
            .refresh()
            .and_then(|()| self.inspect(request))
            .and_then(|after| {
                ensure!(
                    after.satisfied(request.action),
                    "CA store verification failed, inspect other trust sources and retry"
                );
                Ok(self.report(request, after, true))
            });
        if result.is_err() && request.action == Action::Install && !before.managed {
            // Never leave a new source to take effect unexpectedly on the next
            // system refresh. Never undo a removal by restoring trust.
            Anchor::remove_matching(&path, &request.fingerprint)
                .context("CA refresh failed and the new trust source could not be removed")?;
            self.refresh()
                .context("removed the new source, verify the system CA store")?;
        }
        result
    }

    fn refresh(self) -> Result<()> {
        let status = system_command(self.update)
            .args(self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        ensure!(
            status.success(),
            "CA store refresh failed, retry the same trust operation"
        );
        Ok(())
    }
}

/// Checks the system TLS bundle only. A browser or a custom client may use
/// another trust database.
pub fn trusted(fingerprint_sha256: &str) -> Result<bool> {
    let digest = fingerprint(fingerprint_sha256).map_err(anyhow::Error::msg)?;
    Store::system()?.contains(&digest)
}

#[cfg(test)]
mod tests;
