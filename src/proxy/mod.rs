//! The shared proxy, from a command's side: start, stop, refresh and revive the detached
//! `parcela server run` (`daemon`), and install or remove its CA's trust. Liveness is the kernel lock the daemon holds on `owner.lock`; effects go to the recorded birth
//! identity, never a bare PID.
pub mod daemon;
pub mod dashboard;
pub mod devices;
pub mod frontdoor;
pub mod inject;
pub mod opens;
pub mod relay;
pub mod router;
use crate::{
    process::Identity,
    proxy::daemon::ProxyEvidence,
    proxy::frontdoor::FrontDoor,
    proxy::router::{PROTOCOL, Router, VERSION},
    state::private::{self, Lock},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::OpenOptions,
    io::{Read, Seek, SeekFrom, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const STARTUP: Duration = Duration::from_secs(20);

pub enum Status {
    Stopped,
    Running(Router),
    /// A proxy owns the lock but does not verify, for example while forwarding is missing.
    Unhealthy(anyhow::Error),
}

/// Whether a started proxy was already there or launched by this call.
pub enum Started {
    Already(Router),
    Launched(Router),
}
impl Started {
    pub fn router(&self) -> &Router {
        match self {
            Self::Already(router) | Self::Launched(router) => router,
        }
    }
}

pub fn log_path(state: &Path) -> PathBuf {
    router::proxy_dir(state).join("proxy.log")
}

const LOG_LIMIT: u64 = 16 * 1024 * 1024;
const LOG_KEPT: u64 = 1024 * 1024;

/// Cuts the log down to its last lines once it passes the limit. Caddy keeps appending to the same
/// open file, so it has to be cut in place.
pub fn trim_log(path: &Path) -> Result<()> {
    trim(path, LOG_LIMIT, LOG_KEPT)
}

fn trim(path: &Path, limit: u64, kept: u64) -> Result<()> {
    let Ok(mut file) = OpenOptions::new()
        .read(true)
        .append(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    else {
        return Ok(());
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() <= limit {
        return Ok(());
    }
    file.seek(SeekFrom::Start(metadata.len() - kept))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    let start = tail
        .iter()
        .position(|&byte| byte == b'\n')
        .map_or(0, |at| at + 1);
    file.set_len(0)?;
    file.write_all(&tail[start..])?;
    Ok(())
}

/// Read-only: never creates the proxy directory or its lock.
pub fn status(state: &Path) -> Result<Status> {
    let lock = router::proxy_dir(state).join("owner.lock");
    if std::fs::symlink_metadata(&lock).is_err() || Lock::try_acquire(&lock)?.is_some() {
        return Ok(Status::Stopped);
    }
    Ok(match router::current(state) {
        Ok(router) => Status::Running(router),
        Err(error) => Status::Unhealthy(error),
    })
}

/// Watcher sessions share the registry with a live proxy, even though they need no routing.
pub fn check_watcher_compatibility(state: &Path) -> Result<()> {
    check_session_compatibility(state, "watcher-only sessions")
}

pub(crate) fn check_session_compatibility(state: &Path, feature: &str) -> Result<()> {
    match status(state)? {
        Status::Stopped => Ok(()),
        Status::Running(router) => {
            ensure!(router.protocol == PROTOCOL,
                "the running proxy cannot read {feature}; run `parcela server restart` with this Parcela first");
            Ok(())
        }
        Status::Unhealthy(error) => Err(error.context(
            "the running proxy cannot be verified; inspect `parcela server status` before starting services",
        )),
    }
}

/// The recorded owner of the proxy, when its evidence is readable.
pub fn owner(state: &Path) -> Option<(Identity, Identity)> {
    let evidence: ProxyEvidence =
        private::read_json(&router::proxy_dir(state).join("owner.json")).ok()?;
    Some((evidence.daemon, evidence.child))
}

/// The running proxy, starting it on the saved front door when none runs. Used by `up`, `restart`
/// and `run`, so concurrent callers share one proxy.
pub fn ensure_running(state: &Path, host: &str) -> Result<Router> {
    // A proxy that is still starting reads as unhealthy; start() waits for it under the start lock.
    let started = match status(state)? {
        Status::Running(router) => Started::Already(router),
        Status::Stopped | Status::Unhealthy(_) => start(
            state,
            &crate::state::host::caddy(),
            FrontDoor::load(state)?,
            false,
        )?,
    };
    match &started {
        Started::Already(router) => warn_version(router),
        Started::Launched(router) => {
            crate::paint::Paint::note(&started_hint(router, host, trusted(state) == Some(true)))
        }
    }
    ensure!(
        started.router().protocol == PROTOCOL,
        "incompatible owner protocol. Stop older HTTP environments, then run `parcela server refresh`"
    );
    Ok(started.router().clone())
}

/// The old owner protocol sends Caddy JSON. Never strand those owners
/// by replacing their admin socket while a generation is still running.
pub fn check_upgrade(state: &Path) -> Result<()> {
    let directory = router::proxy_dir(state);
    let Ok(evidence) = private::read_json::<ProxyEvidence>(&directory.join("owner.json")) else {
        return Ok(());
    };
    if evidence.router.protocol >= 15 {
        return Ok(());
    }
    if let Some(registry) = crate::state::registry::Registry::open(state, false)? {
        for session in registry.sessions()? {
            if session.router_token.is_none() {
                continue;
            }
            let path = state.join("environments").join(&session.environment_id);
            if crate::environment::record::Record::read(&path, &session)
                .is_ok_and(|record| record.owner_holds(&path))
            {
                bail!(
                    "older HTTP owners are still running. Run `parcela down` in each active checkout, then `parcela server refresh` and start them again with the intended sharing flags"
                );
            }
        }
    }
    Ok(())
}

/// Replace an older running proxy with this executable on its existing front door.
/// The start lock covers the whole replacement, including concurrent refreshes and explicit stops.
/// Stopped proxies stay stopped; environment owners rebind their existing processes afterward.
pub fn refresh(state: &Path) -> Result<Option<Router>> {
    refresh_proxy(state, true)
}

/// Build metadata does not establish release order. Switching between checkouts
/// of the same version must not continually replace the proxy and its sessions.
pub fn refresh_for_command(state: &Path) -> Result<Option<Router>> {
    refresh_proxy(state, false)
}

fn refresh_proxy(state: &Path, explicit: bool) -> Result<Option<Router>> {
    // A current proxy costs one admin round trip, no lock.
    match status(state)? {
        Status::Stopped => return Ok(None),
        Status::Running(router) if router.version == VERSION && router.protocol == PROTOCOL => {
            return Ok(None);
        }
        _ => (),
    }
    let directory = router::proxy_dir(state);
    let _start = Lock::wait_for(&directory.join("start.lock"), STARTUP * 2)?;
    let router = match status(state)? {
        Status::Stopped => return Ok(None),
        Status::Unhealthy(error) => {
            return Err(error.context("cannot verify the running proxy for an automatic refresh"));
        }
        Status::Running(router) => router,
    };
    if router.version == VERSION && router.protocol == PROTOCOL {
        return Ok(None);
    }
    let installed = semver::Version::parse(VERSION)?;
    let running = semver::Version::parse(&router.version)?;
    let order = running.cmp_precedence(&installed);
    if router.protocol > PROTOCOL
        || order.is_gt()
        || (!explicit && order.is_eq() && router.version != VERSION)
    {
        return Ok(None);
    }
    check_upgrade(state)?;
    // Check the replacement binary before withdrawing working routes.
    let backend = crate::process::version(&crate::state::host::caddy(), "version")?;
    ensure!(
        backend.starts_with("v2."),
        "unsupported Caddy version: {backend}"
    );
    crate::paint::Paint::note(&format!(
        "updating the proxy from {} to {VERSION}; application processes keep running",
        router.version
    ));
    stop_locked(state)?;
    let started = launch_locked(
        state,
        &crate::state::host::caddy(),
        router.front_door,
        true,
        false,
    )?;
    ensure!(
        started.router().protocol == PROTOCOL && started.router().version == VERSION,
        "replacement proxy does not match this Parcela"
    );
    Ok(Some(started.router().clone()))
}

/// The notice for a proxy `up` just started, naming `parcela trust` only while it is needed.
pub fn started_hint(router: &Router, host: &str, trusted: bool) -> String {
    if trusted {
        return format!("started the proxy on :{}", router.front_door.https);
    }
    format!(
        "started the proxy on :{}; run `parcela trust` to trust {}",
        router.front_door.https,
        router.front_door.url(host)
    )
}

pub fn protocol_warning(router: &Router) -> Option<String> {
    use std::cmp::Ordering;
    match router.protocol.cmp(&PROTOCOL) {
        Ordering::Equal => None,
        Ordering::Less => Some(format!(
            "the running proxy is from Parcela {}, older than this {VERSION}; run `parcela server restart` to update it",
            router.version
        )),
        Ordering::Greater => Some(format!(
            "the running proxy is from Parcela {}, newer than this {VERSION}; run `parcela upgrade`",
            router.version
        )),
    }
}
fn warn_version(router: &Router) {
    if let Some(warning) = protocol_warning(router) {
        crate::paint::Paint::note(&warning);
    }
}

/// Start the proxy in the background and wait until Caddy answers on its admin socket.
/// `explicit` means the person chose `front_door`, so a different running one is an error.
pub fn start(state: &Path, caddy: &str, front_door: FrontDoor, explicit: bool) -> Result<Started> {
    launch(state, caddy, front_door, explicit, false)
}

/// Written by `stop` so running environments leave a deliberately stopped proxy alone.
const STOPPED: &str = "stopped";

/// Restart a proxy that died while environments still use it, for example after Caddy crashed or
/// the system killed it. Returns false, and starts nothing, after a deliberate `parcela server stop`.
pub fn revive(state: &Path) -> Result<bool> {
    if router::proxy_dir(state).join(STOPPED).exists()
        || matches!(status(state)?, Status::Running(_))
    {
        return Ok(false);
    }
    match launch(
        state,
        &crate::state::host::caddy(),
        FrontDoor::load(state)?,
        false,
        true,
    )? {
        Started::Launched(_) => Ok(true),
        Started::Already(_) => Ok(false),
    }
}

fn launch(
    state: &Path,
    caddy: &str,
    front_door: FrontDoor,
    explicit: bool,
    revive: bool,
) -> Result<Started> {
    let directory = router::proxy_dir(state);
    private::directory(&directory)?;
    let _start = Lock::wait_for(&directory.join("start.lock"), STARTUP)?;
    launch_locked(state, caddy, front_door, explicit, revive)
}

fn launch_locked(
    state: &Path,
    caddy: &str,
    front_door: FrontDoor,
    explicit: bool,
    revive: bool,
) -> Result<Started> {
    let directory = router::proxy_dir(state);
    // Checked under the start lock, so a revive never undoes a stop that ran meanwhile.
    if directory.join(STOPPED).exists() {
        ensure!(!revive, "the proxy was stopped on purpose");
        std::fs::remove_file(directory.join(STOPPED))?;
    }
    match status(state)? {
        Status::Running(router) if explicit && router.front_door != front_door => bail!(
            "the proxy is already running with {}; switch with `parcela server restart --port {}`",
            router.front_door.describe(),
            front_door.https
        ),
        Status::Running(router) => return Ok(Started::Already(router)),
        Status::Unhealthy(error) => {
            return Err(error.context("the proxy is running but not answering"));
        }
        Status::Stopped => {}
    }
    let log_file = log_path(state);
    let log = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&log_file)?;
    let metadata = log.metadata()?;
    // SAFETY: getuid has no pointers or failure case.
    ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::getuid() }
            && metadata.mode() & 0o077 == 0,
        "proxy log must be a private user-owned regular file"
    );
    let offset = metadata.len();
    let mut command = crate::process::reexec()?;
    command
        .arg("--state-dir")
        .arg(state.canonicalize()?)
        .args(["server", "run", "--caddy", caddy])
        .current_dir(&directory)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    command.args(["--port", &front_door.https.to_string()]);
    // Sharing is per run: the long-lived proxy, and what its pages start, never inherit one.
    for name in crate::share::VARIABLES {
        command.env_remove(name);
    }
    // SAFETY: setsid is async-signal-safe and touches no memory; a new session keeps terminal
    // signals for the caller away from the daemon.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().context("launch the proxy daemon")?;
    let deadline = Instant::now() + STARTUP;
    loop {
        if child.try_wait()?.is_some() {
            bail!("{}", startup_failure(&log_file, offset));
        }
        if let Status::Running(router) = status(state)?
            && owner(state).is_some_and(|(daemon, _)| daemon.pid == child.id())
        {
            // Reap the daemon if it ever exits while this process lives on, as `up` does.
            std::thread::spawn(move || child.wait());
            return Ok(Started::Launched(router));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "the proxy did not answer within {}s; see {}",
                STARTUP.as_secs(),
                log_file.display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The daemon's own last error line, which names the cause and its fix.
fn startup_failure(log: &Path, offset: u64) -> String {
    let text = std::fs::read(log).unwrap_or_default();
    let fresh = String::from_utf8_lossy(text.get(offset as usize..).unwrap_or_default());
    let last = fresh
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim_start_matches("parcela: ").to_owned());
    match last {
        Some(line) => format!("the proxy did not start: {line}"),
        None => format!("the proxy exited during startup; see {}", log.display()),
    }
}

/// Stop the proxy. Returns false when none was running.
pub fn stop(state: &Path) -> Result<bool> {
    let directory = router::proxy_dir(state);
    if std::fs::symlink_metadata(&directory).is_err() {
        return Ok(false);
    }
    let _start = Lock::wait_for(&directory.join("start.lock"), STARTUP)?;
    stop_locked(state)
}

fn stop_locked(state: &Path) -> Result<bool> {
    let directory = router::proxy_dir(state);
    private::write_bytes(&directory.join(STOPPED), b"")?;
    let lock = directory.join("owner.lock");
    let daemon_running =
        std::fs::symlink_metadata(&lock).is_ok() && Lock::try_acquire(&lock)?.is_none();
    let evidence: Option<ProxyEvidence> = private::read_json(&directory.join("owner.json")).ok();
    let Some(evidence) = evidence else {
        ensure!(
            !daemon_running,
            "the proxy lock is held by a process Parcela did not record; stop it by hand"
        );
        return Ok(false);
    };
    if evidence.daemon.alive() {
        // SAFETY: kill takes no pointers; the PID was just matched to its recorded birth identity.
        ensure!(
            unsafe { libc::kill(evidence.daemon.pid as i32, libc::SIGTERM) } == 0,
            "cannot signal the proxy: {}",
            std::io::Error::last_os_error()
        );
    } else if evidence.child.alive() {
        daemon::stop_caddy(state, &evidence.router, &evidence.child)?;
    } else {
        ensure!(
            !daemon_running,
            "the proxy lock is held by a process Parcela did not record; stop it by hand"
        );
        return Ok(false);
    }
    let deadline = Instant::now() + STARTUP;
    while evidence.daemon.alive() || evidence.child.alive() {
        ensure!(
            Instant::now() < deadline,
            "the proxy did not stop within {}s; see {}",
            STARTUP.as_secs(),
            log_path(state).display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(true)
}

/// The root certificate of the proxy's private CA, for `curl --cacert` and trust stores.
pub fn certificate(state: &Path) -> PathBuf {
    router::proxy_dir(state).join("data/pki/authorities/local/root.crt")
}

/// The root certificate in DER, decoded from Caddy's PEM file.
pub fn certificate_der(state: &Path) -> Result<Vec<u8>> {
    let path = certificate(state);
    let pem = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "no certificate authority yet at {}; start the proxy with `parcela server start`",
            path.display()
        )
    })?;
    let body: String = pem
        .lines()
        .skip_while(|line| *line != "-----BEGIN CERTIFICATE-----")
        .skip(1)
        .take_while(|line| *line != "-----END CERTIFICATE-----")
        .collect();
    base64(&body).with_context(|| format!("unreadable certificate {}", path.display()))
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    let (mut buffer, mut bits) = (0u32, 0);
    for byte in text.bytes().filter(|byte| *byte != b'=') {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = buffer << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
        }
    }
    (!bytes.is_empty()).then_some(bytes)
}

/// The SHA-256 fingerprint people compare on a phone: uppercase hex pairs joined by colons.
pub fn fingerprint(der: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(der)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Whether the system trusts this proxy's CA, or None when it cannot tell. Read-only.
pub fn trusted(state: &Path) -> Option<bool> {
    let certificate = certificate(state);
    if !certificate.is_file() {
        return None;
    }
    let mut command = if cfg!(target_os = "macos") {
        let mut command = Command::new("/usr/bin/security");
        // A local CA needs no issuer lookup over the network.
        command.args(["verify-cert", "-L", "-c"]);
        command
    } else {
        let mut command = Command::new("openssl");
        command.arg("verify");
        command
    };
    verify_trust(command.arg(&certificate))
}

// This diagnostic runs during startup. A stalled verifier must neither block
// an environment nor count as evidence that the CA needs to be installed.
fn verify_trust(command: &mut Command) -> Option<bool> {
    crate::process::capture(command, Duration::from_secs(2), 8192)
        .ok()
        .map(|output| output.status.success())
}

/// `caddy trust` against this proxy: the same private storage and admin socket (from the
/// generated config), so it installs Parcela's CA and never another Caddy's.
pub fn trust_command(state: &Path, caddy: &str) -> Command {
    let directory = router::proxy_dir(state);
    let mut command = Command::new(caddy);
    command
        .arg("trust")
        .arg("--config")
        .arg(directory.join("caddy.json"))
        .current_dir(&directory)
        .env("XDG_DATA_HOME", directory.join("data"))
        .env("XDG_CONFIG_HOME", directory.join("config"));
    command
}

pub fn install_trust(state: &Path, caddy: &str) -> Result<()> {
    let certificate = certificate(state);
    eprintln!(
        "Adding Parcela's certificate authority to the system trust store. It may ask for your password.\n  certificate  {}\n  undo         parcela trust --remove",
        certificate.display(),
    );
    let status = trust_command(state, caddy)
        .status()
        .with_context(|| format!("run {caddy} trust"))?;
    anyhow::ensure!(status.success(), "{caddy} trust failed ({status})");
    eprintln!("Trusted. Restart the browser if it still warns.");
    Ok(())
}

pub fn remove_trust(state: &Path, caddy: &str) -> Result<()> {
    let certificate = certificate(state);
    eprintln!(
        "Removing Parcela's certificate authority from the system trust store. It may ask for your password.\n  certificate  {}",
        certificate.display()
    );
    let status = Command::new(caddy)
        .arg("untrust")
        .arg("--cert")
        .arg(&certificate)
        .status()
        .with_context(|| format!("run {caddy} untrust"))?;
    anyhow::ensure!(status.success(), "{caddy} untrust failed ({status})");
    eprintln!("Untrusted. `parcela trust` adds it back.");
    Ok(())
}

/// The first `up` in a terminal trusts a new CA, behind the system's own password prompt, so
/// HTTPS works without a separate `parcela trust`. Asked once per CA, never without a
/// terminal (agents, scripts, CI), and never with `PARCELA_NO_TRUST=1`.
pub fn offer_trust(state: &Path) {
    use std::io::IsTerminal;
    if std::env::var("PARCELA_NO_TRUST").is_ok_and(|value| !value.is_empty() && value != "0")
        || crate::state::host::Host::current().is_ok_and(|host| host.trust == Some(false))
        || !std::io::stdin().is_terminal()
        || !std::io::stderr().is_terminal()
    {
        return;
    }
    let certificate = certificate(state);
    let asked = state.join("proxy/trust-asked.crt");
    let Ok(current) = std::fs::read(&certificate) else {
        return;
    };
    if std::fs::read(&asked).is_ok_and(|previous| previous == current)
        || trusted(state) != Some(false)
    {
        return;
    }
    // Recorded first, so a declined prompt is not asked again on every `up`.
    if crate::state::private::write_bytes(&asked, &current).is_err() {
        return;
    }
    if let Err(error) = install_trust(state, &crate::state::host::caddy()) {
        crate::paint::Paint::note(&format!(
            "the certificate authority is not trusted ({error:#}); run `parcela trust` to try again"
        ));
    }
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsStr, path::Path};

    #[test]
    fn stalled_trust_verification_leaves_trust_unknown() {
        let mut verifier = std::process::Command::new("sleep");
        verifier.arg("5");
        assert_eq!(super::verify_trust(&mut verifier), None);
    }

    #[test]
    fn trust_runs_caddy_trust_with_the_proxys_private_config_and_storage() {
        let command = super::trust_command(Path::new("/state"), "/bin/caddy");
        assert_eq!(command.get_program(), "/bin/caddy");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["trust", "--config", "/state/proxy/caddy.json"]
        );
        assert_eq!(command.get_current_dir(), Some(Path::new("/state/proxy")));
        let envs: Vec<(&OsStr, Option<&OsStr>)> = command.get_envs().collect();
        assert_eq!(
            envs,
            [
                (
                    OsStr::new("XDG_CONFIG_HOME"),
                    Some(OsStr::new("/state/proxy/config"))
                ),
                (
                    OsStr::new("XDG_DATA_HOME"),
                    Some(OsStr::new("/state/proxy/data"))
                ),
            ]
        );
        assert_eq!(
            super::certificate(Path::new("/state")),
            Path::new("/state/proxy/data/pki/authorities/local/root.crt")
        );
    }

    #[test]
    fn the_fingerprint_matches_openssl_for_the_pem_root() {
        let directory = tempfile::tempdir().unwrap();
        let path = super::certificate(directory.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, include_str!("../../tests/fixtures/root.crt")).unwrap();
        let der = super::certificate_der(directory.path()).unwrap();
        assert_eq!(der[0], 0x30, "a DER SEQUENCE");
        assert_eq!(
            super::fingerprint(&der),
            "5F:56:AE:9D:1C:80:6F:DA:98:1E:2E:E5:3D:00:70:14:26:4B:EB:17:B3:69:9B:FC:27:DD:20:BB:28:CD:EB:06",
            "openssl x509 -noout -fingerprint -sha256"
        );
        assert!(super::base64("a*b").is_none());
    }
}

#[test]
fn a_long_log_keeps_its_last_whole_lines_and_a_short_one_is_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("proxy.log");
    std::fs::write(&path, "first line\nsecond line\nthird\n").unwrap();
    trim(&path, 100, 10).unwrap();
    assert!(std::fs::read_to_string(&path).unwrap().starts_with("first"));
    trim(&path, 20, 10).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "third\n");
    trim(&temp.path().join("missing.log"), 1, 1).unwrap();
}
