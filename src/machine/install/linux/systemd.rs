//! Ask PID 1 to own the listeners, including on the default high port. The
//! same boot path is used for explicit 443. No executable gains capabilities.
pub mod agents;
pub mod boot;
#[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
pub mod review;

use super::{
    activation::{self, addresses},
    command,
    files::{self, Documents, Links},
    identities::{EDGE, ISSUER},
    policy::*,
};
use crate::machine::install::journal::Deployment;
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    net::{IpAddr, SocketAddr},
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub const SOCKET: &str = "parcela-https.socket";
pub const EDGE_JOB: &str = "parcela-edge.service";
pub const ISSUER_JOB: &str = "parcela-issuer.service";
pub const JOBS: [&str; 3] = [SOCKET, EDGE_JOB, ISSUER_JOB];
const UNITS: &str = "/etc/systemd/system";
// Fedora 44's global service default contains only TimeoutStopFailureMode=abort.
// Pin the vendor file, including its protected location. Never apply this
// exception to a unit-specific override or a different distribution revision.
const TIMEOUT_DEFAULT: &str = "/usr/lib/systemd/system/service.d/10-timeout-abort.conf";
const TIMEOUT_DIGEST: &str = "ae6b234f92bc22f1201a7572b59b454c9809f33c80d13f361b9674e1801acc37";

fn timeout_default(path: &Path) -> bool {
    path == Path::new(TIMEOUT_DEFAULT) && files::artifact_at(path, TIMEOUT_DIGEST).unwrap_or(false)
}
pub const SWITCH: &str = "/var/lib/parcela/switching";
pub const TMPFILES: &str = "/etc/tmpfiles.d/parcela.conf";

pub fn units(machine: &Machine) -> Documents {
    let streams = machine
        .local
        .ports()
        .flat_map(addresses)
        .map(|addr| format!("ListenStream={addr}\n"))
        .collect::<String>();
    let socket = format!(
        "[Unit]
Description=Parcela loopback HTTPS

[Socket]
{streams}BindIPv6Only=ipv6-only
ReusePort=no
Service={EDGE_JOB}

[Install]
WantedBy=sockets.target
"
    );
    let edge = service(
        EDGE,
        EDGE,
        "__edge",
        &format!("Requires={SOCKET}\nWants={ISSUER_JOB}\nAfter={SOCKET} {ISSUER_JOB}\n"),
        &format!("{EDGE_STATE} {RUNTIME}/edge"),
        &edge_network(machine),
    );
    let issuer = service(
        ISSUER,
        ISSUER,
        "__issuer",
        "",
        &format!("{RUNTIME}/issuer"),
        "RestrictAddressFamilies=AF_UNIX",
    );
    BTreeMap::from([
        (format!("{UNITS}/{SOCKET}"), socket),
        (format!("{UNITS}/{EDGE_JOB}"), edge),
        (format!("{UNITS}/{ISSUER_JOB}"), issuer),
    ])
}

fn edge_network(machine: &Machine) -> String {
    // Only the opted-in, unprivileged edge needs control-plane, DNS,
    // relay and peer connectivity. The issuer remains AF_UNIX only.
    #[cfg(feature = "native-tailnet")]
    if machine.tailnet.is_some() {
        return concat!(
            "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK\n",
            "Environment=TS_NO_LOGS_NO_SUPPORT=true\n",
            "UnsetEnvironment=TS_AUTHKEY TSNET_AUTHKEY TSNET_FORCE_LOGIN TS_CONTROL_URL TS_CLIENT_SECRET ",
            "SSL_CERT_FILE SSL_CERT_DIR GODEBUG HTTP_PROXY HTTPS_PROXY ALL_PROXY http_proxy https_proxy all_proxy"
        ).to_owned();
    }
    let families = "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6";
    let local = "IPAddressDeny=any\nIPAddressAllow=localhost";
    if let Some(link) = &machine.lan {
        format!("{families} AF_NETLINK\n{local} {}", link.subnet())
    } else {
        format!("{families}\n{local}")
    }
}

fn service(
    role: &str,
    user: &str,
    action: &str,
    dependencies: &str,
    writable: &str,
    restrictions: &str,
) -> String {
    format!(
        "[Unit]
Description=Parcela {role}
After=systemd-tmpfiles-setup.service
ConditionPathExists={POLICY}
ConditionPathExists=!{SWITCH}
{dependencies}
[Service]
Type=exec
WatchdogSignal=SIGKILL
User={user}
Group={user}
UMask=0027
ExecStart={EXECUTABLE} {action}
Restart=on-failure
RestartSec=1
NoNewPrivileges=yes
CapabilityBoundingSet=
PrivateDevices=yes
PrivateTmp=yes
ProtectSystem=strict
ProtectHome=yes
ProtectControlGroups=yes
ProtectKernelModules=yes
ProtectKernelTunables=yes
{restrictions}
ReadWritePaths={writable}

[Install]
WantedBy=multi-user.target
"
    )
}

pub fn links(machine: &Machine) -> Links {
    let mut links = BTreeMap::from([(files::LINK.into(), EXECUTABLE.into())]);
    for name in JOBS {
        let target = if name == SOCKET {
            "sockets"
        } else {
            "multi-user"
        };
        links.insert(
            format!("{UNITS}/{target}.target.wants/{name}"),
            format!("{UNITS}/{name}"),
        );
    }
    links.extend(boot::links(machine));
    links
}

pub fn runtime(machine: &Machine) -> String {
    let mut text = format!(
        "d {RUNTIME} 0755 root root -\nd {RUNTIME}/edge 0755 {EDGE} {EDGE} -\nd {RUNTIME}/issuer 2750 {ISSUER} {EDGE} -\n"
    );
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    if let Some(review) = machine.review() {
        text.push_str(&format!(
            "d {} 2750 {} {EDGE} -\n",
            review::RUNTIME,
            review.uid
        ));
    }
    for a in machine.accounts.iter().filter(|a| a.enabled) {
        text.push_str(&format!(
            "d {} 2750 {} {EDGE} -\n",
            a.runtime().display(),
            a.uid
        ));
    }
    text
}

pub fn control(args: &[&str]) -> Result<()> {
    command("systemctl", args)?;
    Ok(())
}

#[derive(Default)]
struct Unit {
    active: bool,
    running: bool,
    main_pid: Option<u32>,
    user: String,
    group: String,
    enabled: bool,
    path: String,
    overrides: bool,
    listen: Vec<SocketAddr>,
}

fn network_stream(value: &str) -> Option<SocketAddr> {
    let address = value.strip_suffix(" (Stream)")?;
    if let Some(port) = address
        .strip_prefix("*:")
        .and_then(|s| s.parse().ok())
        .or_else(|| address.parse::<u16>().ok())
    {
        return Some(([0; 4], port).into());
    }
    address.parse().ok()
}

fn parse_units(output: &str) -> BTreeMap<String, Unit> {
    parse_with_default(output, timeout_default)
}

fn parse_with_default(output: &str, verified: impl Fn(&Path) -> bool) -> BTreeMap<String, Unit> {
    let mut units = BTreeMap::new();
    for block in output.split("\n\n") {
        let mut unit = Unit::default();
        let mut name = "";
        let mut overrides = "";
        let mut abort = false;
        let mut kill = false;
        for (key, value) in block.lines().filter_map(|line| line.split_once('=')) {
            match key {
                "Id" => name = value,
                "User" => unit.user = value.into(),
                "Group" => unit.group = value.into(),
                "MainPID" => unit.main_pid = value.parse().ok().filter(|pid| *pid > 0),
                "ActiveState" => {
                    unit.running = value == "active";
                    unit.active = matches!(value, "active" | "activating" | "reloading")
                }
                "FragmentPath" => unit.path = value.into(),
                "DropInPaths" => overrides = value,
                "TimeoutStopFailureMode" => abort = value == "abort",
                "WatchdogSignal" => kill = value.parse().ok() == Some(libc::SIGKILL),
                "Listen" => unit.listen.extend(network_stream(value)),
                _ => {}
            }
        }
        if !name.is_empty() {
            // systemd uses WatchdogSignal for abort-mode stop timeouts.
            // Never permit a timed-out service to dump its process memory.
            let verified_default =
                name.ends_with(".service") && abort && kill && verified(Path::new(overrides));
            unit.overrides = !overrides.is_empty() && !verified_default;
            units.insert(name.to_owned(), unit);
        }
    }
    units
}

fn enabled_sockets(files: &str) -> BTreeSet<&str> {
    files
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let name = fields.next()?;
            (name.ends_with(".socket") && matches!(fields.next()?, "enabled" | "enabled-runtime"))
                .then_some(name)
        })
        .collect()
}

/// Orphan drop-ins may not appear in systemctl show until the unit is
/// installed. Check the manager's actual search path *before* writing it.
pub fn verify_unit_paths() -> Result<()> {
    verify_paths(&BTreeSet::new())
}

fn verify_paths(extra: &BTreeSet<String>) -> Result<()> {
    let names = || JOBS.into_iter().chain(extra.iter().map(String::as_str));
    let paths = command("systemctl", &["show", "--property=UnitPath", "--value"])?;
    let roots: BTreeSet<_> = paths
        .split(|c: char| c.is_ascii_whitespace() || c == ':')
        .filter(|part| !part.is_empty())
        .chain([
            UNITS,
            "/run/systemd/system",
            "/usr/lib/systemd/system",
            "/usr/local/lib/systemd/system",
        ])
        .collect();
    for root in roots {
        if root == "/lib/systemd/system"
            && fs::symlink_metadata("/lib").is_ok_and(|m| m.is_symlink() && m.uid() == 0)
            && matches!(
                fs::read_link("/lib")?.to_str(),
                Some("usr/lib" | "/usr/lib")
            )
        {
            continue;
        }
        let directory = Path::new(root);
        if files::inspect(directory)?.is_none() {
            continue;
        }
        admin_directory(directory)?;
        for name in names() {
            let fragment = directory.join(name);
            ensure!(
                root == UNITS || files::inspect(&fragment)?.is_none(),
                "another systemd unit occupies {}",
                fragment.display()
            );
            if root != UNITS && extra.contains(name) {
                let link = directory.join("multi-user.target.wants").join(name);
                ensure!(
                    files::inspect(&link)?.is_none(),
                    "unmanaged boot service link at {}",
                    link.display()
                );
            }
            for suffix in ["wants", "requires", "upholds"] {
                let dependency = directory.join(format!("{name}.{suffix}"));
                ensure!(
                    files::inspect(&dependency)?.is_none(),
                    "unmanaged unit dependencies in {}",
                    dependency.display()
                );
            }
        }
        for name in names()
            .chain(["parcela-.service", "parcela-.socket", "service", "socket"])
            .chain(
                extra
                    .iter()
                    .any(|s| s.starts_with("parcela-agent-"))
                    .then_some("parcela-agent-.service"),
            )
        {
            let overrides = directory.join(format!("{name}.d"));
            if files::inspect(&overrides)?.is_some() {
                admin_directory(&overrides)?;
                reject_dropins(&overrides)?;
            }
        }
    }
    Ok(())
}

fn reject_dropins(directory: &Path) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        ensure!(
            path.extension().is_none_or(|s| s != "conf") || timeout_default(&path),
            "unexpected systemd override at {}",
            path.display()
        );
    }
    Ok(())
}

pub struct Jobs {
    units: BTreeMap<String, Unit>,
}

impl Jobs {
    #[cfg(test)]
    pub(super) fn from_show(output: &str) -> Self {
        Self {
            units: parse_units(output),
        }
    }

    pub fn load(managed: bool) -> Result<Self> {
        // systemctl returns failure when a name glob has no matches. A
        // clean host should normally have no Parcela units at all.
        let files = command(
            "systemctl",
            &[
                "list-unit-files",
                "--no-legend",
                "--plain",
                "--type=service,socket",
            ],
        )?;
        let loaded = command(
            "systemctl",
            &[
                "list-units",
                "--all",
                "--no-legend",
                "--plain",
                "--type=service,socket",
            ],
        )?;
        let mut query = vec![
            "show",
            "--property=Id,ActiveState,Listen,FragmentPath,DropInPaths,MainPID,User,Group,TimeoutStopFailureMode,WatchdogSignal",
            "--",
        ];
        let enabled = enabled_sockets(&files);
        let mut names = enabled.clone();
        names.extend(
            loaded
                .lines()
                .filter_map(|line| line.split_whitespace().next())
                .filter(|name| name.ends_with(".socket") || name.starts_with("parcela-")),
        );
        names.extend(
            files
                .lines()
                .filter_map(|line| line.split_whitespace().next())
                .filter(|name| JOBS.contains(name) || boot::is_job(name)),
        );
        let mut units = if names.is_empty() {
            BTreeMap::new()
        } else {
            query.extend(names);
            parse_units(&command("systemctl", &query)?)
        };
        for name in enabled {
            units
                .get_mut(name)
                .with_context(|| format!("cannot inspect enabled systemd socket {name}"))?
                .enabled = true;
        }
        for name in files
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .chain(units.keys().map(String::as_str))
        {
            if JOBS.contains(&name) {
                ensure!(
                    managed,
                    "pre-existing systemd job {name}; inspect and retire it separately"
                );
                if let Some(unit) = units.get(name) {
                    ensure!(
                        !unit.overrides
                            && (unit.path == format!("{UNITS}/{name}")
                                || !unit.active && unit.path.is_empty()),
                        "unexpected unit path or override for {name}"
                    );
                }
            }
            ensure!(
                !matches!(
                    name,
                    "parcela-https.service"
                        | "parcela-http.service"
                        | "parcela-http.socket"
                        | "parcela-lan.service"
                        | "parcela-lan.socket"
                ),
                "legacy job {name} requires separate removal"
            );
        }
        Ok(Self { units })
    }

    pub fn active(&self, job: &str) -> bool {
        self.units.get(job).is_some_and(|unit| unit.active)
    }

    pub fn check_port(&self, port: u16, owned: &[Local]) -> Result<bool> {
        let pair = addresses(port);
        let managed = self.units.get(SOCKET).is_some_and(|unit| {
            owned.iter().any(|local| {
                local.ports().any(|p| p == port)
                    && unit.listen.len() == local.ports().count() * 2
                    && local
                        .ports()
                        .flat_map(addresses)
                        .all(|addr| unit.listen.contains(&addr))
            })
        });
        let existing = managed && self.active(SOCKET);
        for (name, unit) in self.units.iter().filter(|(_, u)| u.active || u.enabled) {
            if name == SOCKET && managed {
                continue;
            }
            for addr in &unit.listen {
                if overlaps(*addr, port) {
                    occupied(*addr, name)?;
                }
            }
        }
        let mut seen = HashSet::new();
        for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
            let table = fs::read_to_string(file)
                .with_context(|| format!("inspect Linux TCP sockets in {file}"))?;
            for line in table.lines().skip(1) {
                let Some((address, uid)) = tcp_listener(line)? else {
                    continue;
                };
                if overlaps(address, port)
                    && !(existing && pair.contains(&address) && uid == 0 && seen.insert(address))
                {
                    occupied(address, &format!("UID {uid}"))?;
                }
            }
        }
        ensure!(
            !existing || seen.len() == 2,
            "cannot verify both systemd loopback listeners"
        );
        Ok(existing)
    }

    pub fn ready(&self, machine: &Machine) -> bool {
        JOBS.iter().all(|name| self.active(name)) && sockets_ready(machine)
    }
}

fn socket_ready(path: &str, uid: u32) -> bool {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket() && m.uid() == uid) {
        return false;
    }
    // A stale pathname can survive an abrupt process exit. Require the
    // corresponding listening AF_UNIX stream in the kernel table.
    fs::read("/proc/net/unix").is_ok_and(|bytes| {
        bytes
            .split(|b| *b == b'\n')
            .filter_map(|row| std::str::from_utf8(row).ok())
            .any(|row| {
                // The inode field is space-padded. After its delimiter,
                // every byte, including trailing whitespace, is the name.
                let mut fields = row.splitn(7, ' ');
                fields.nth(3) == Some("00010000")
                    && fields.next() == Some("0001")
                    && fields.next() == Some("01")
                    && fields
                        .next()
                        .and_then(|rest| rest.trim_start().split_once(' '))
                        .is_some_and(|(_, name)| name == path)
            })
    })
}

fn sockets_ready(machine: &Machine) -> bool {
    socket_ready(ISSUER_SOCKET, machine.issuer_uid) && socket_ready(EDGE_SOCKET, machine.edge_uid)
}

pub fn wait_for_issuer(machine: &Machine) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if socket_ready(ISSUER_SOCKET, machine.issuer_uid) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    bail!("issuer did not return after rotation; inspect {ISSUER_JOB}, then rerun install")
}

pub fn wait_ready(machine: &Machine) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut confirmation = None;
    while Instant::now() < deadline {
        if sockets_ready(machine) {
            let jobs = Jobs::load(true)?;
            if jobs.ready(machine) && activation::reserved(&jobs, machine.local, &[machine.local])?
            {
                match crate::machine::edge::confirm(machine) {
                    Ok(()) => return Ok(()),
                    Err(error) => confirmation = Some(error),
                }
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
    if let Some(error) = confirmation {
        return Err(error.context("edge did not confirm the new policy and issuer"));
    }
    bail!("service startup incomplete; inspect {EDGE_JOB} and {ISSUER_JOB}, then rerun install")
}

fn occupied(address: SocketAddr, owner: &str) -> Result<()> {
    bail!(
        "TCP {address} is already held by {owner}; leave it in place and explicitly choose --port 1443 or another free high port"
    )
}

fn overlaps(address: SocketAddr, port: u16) -> bool {
    let ip = address.ip().to_canonical();
    address.port() == port && (ip.is_unspecified() || addresses(port).iter().any(|a| a.ip() == ip))
}

fn tcp_listener(row: &str) -> Result<Option<(SocketAddr, u32)>> {
    let fields: Vec<_> = row.split_whitespace().collect();
    ensure!(fields.len() >= 8, "truncated Linux socket table");
    if fields[3] != "0A" {
        return Ok(None);
    }
    let (ip, port) = fields[1]
        .split_once(':')
        .context("invalid Linux socket address")?;
    let mut bytes = [0u8; 16];
    ensure!(
        matches!(ip.len(), 8 | 32) && ip.is_ascii(),
        "invalid Linux address length"
    );
    let (words, _) = bytes.as_chunks_mut::<4>();
    let (encoded, _) = ip.as_bytes().as_chunks::<8>();
    for (word, chunk) in words.iter_mut().zip(encoded) {
        *word = u32::from_str_radix(std::str::from_utf8(chunk)?, 16)?.to_ne_bytes();
    }
    let ip = if ip.len() == 8 {
        IpAddr::from(<[u8; 4]>::try_from(&bytes[..4])?)
    } else {
        IpAddr::from(bytes)
    };
    Ok(Some((
        SocketAddr::new(ip, u16::from_str_radix(port, 16)?),
        fields[7].parse()?,
    )))
}

fn marker(machine: &Machine) -> String {
    format!(
        "{} {} {}\n",
        machine.id, machine.revision, machine.local.port
    )
}

pub fn switching(machine: &Machine) -> Result<bool> {
    let path = Path::new(SWITCH);
    let Some(metadata) = files::inspect(path)? else {
        return Ok(false);
    };
    ensure!(
        metadata.mode() & 0o7777 == 0o600 && read_admin(path)? == marker(machine),
        "unrecognized listener handover marker"
    );
    Ok(true)
}

pub fn finish_switch(machine: &Machine) -> Result<()> {
    if switching(machine)? {
        files::remove(Path::new(SWITCH))?;
    }
    Ok(())
}

pub fn snapshot() -> Result<Documents> {
    let mut backup = Documents::new();
    for name in JOBS {
        let path = format!("{UNITS}/{name}");
        if files::inspect(Path::new(&path))?.is_some() {
            let contents = read_admin(Path::new(&path))?;
            backup.insert(path, contents);
        }
    }
    Ok(backup)
}

fn stop_pair(jobs: &Jobs) -> Result<()> {
    let mut stop = vec!["stop"];
    for name in [SOCKET, EDGE_JOB] {
        if jobs
            .units
            .get(name)
            .is_some_and(|unit| !unit.path.is_empty())
        {
            stop.push(name);
        }
    }
    if stop.len() > 1 {
        control(&stop)?;
    }
    Ok(())
}

/// The marker keeps socket activation from starting an edge on a partially
/// committed policy. Only the exact pending operation may clear it.
pub fn reserve(next: &Machine, jobs: &Jobs) -> Result<()> {
    if !switching(next)? {
        files::write(Path::new(SWITCH), &marker(next), 0o600, 0)?;
    }
    stop_pair(jobs)?;
    for (path, text) in units(next) {
        files::write(Path::new(&path), &text, 0o644, 0)?;
    }
    verify_unit_paths()?;
    control(&["daemon-reload"])?;
    activation::reserved(&Jobs::load(true)?, next.local, &[next.local])?;
    control(&["start", SOCKET])?;
    ensure!(
        activation::reserved(&Jobs::load(true)?, next.local, &[next.local])?,
        "systemd did not reserve every listener"
    );
    Ok(())
}

/// Restore exact previous unit bytes, not the new build's templates. No
/// enrollment or key has been created yet, even for a late bind failure.
pub fn rollback(next: &Machine, previous: Option<&Deployment>, backup: &Documents) -> Result<()> {
    let staged = switching(next)?;
    if !staged && previous.is_some() && backup.is_empty() {
        // A policy-only change did not stage a listener or save any units.
        return Ok(());
    }
    verify_unit_paths()?;
    if staged {
        let candidate = units(next);
        for (name, bytes) in snapshot()? {
            ensure!(
                candidate.get(&name) == Some(&bytes) || backup.get(&name) == Some(&bytes),
                "refusing to replace an unexpected unit during rollback: {name}"
            );
        }
        stop_pair(&Jobs::load(true)?)?;
        for path in candidate.keys() {
            if let Some(original) = backup.get(path) {
                files::write(Path::new(path), original, 0o644, 0)?;
            } else {
                files::remove(Path::new(path))?;
            }
        }
        control(&["daemon-reload"])?;
    }
    ensure!(snapshot()? == *backup, "unit rollback incomplete");
    if let Some(installed) = previous {
        // A crash after removing SWITCH can leave PID 1 listening with the
        // edge still stopped. Revalidate the old deployment before starting
        // it on either path, without waiting for a browser to activate it.
        let previous = &installed.machine;
        ensure!(
            Machine::load()? == *previous,
            "previous machine policy changed during handover"
        );
        ensure!(
            files::check_binary(&[&installed.sha256])?,
            "previous executable missing during handover"
        );
        for name in JOBS {
            let path = format!("{UNITS}/{name}");
            ensure!(
                backup.get(&path).is_some_and(
                    |bytes| installed.documents.get(&path) == Some(&digest(bytes.as_bytes()))
                ),
                "missing or unrecognized previous unit at {path}"
            );
        }
        if staged {
            control(&["start", SOCKET])?;
        }
        ensure!(
            activation::reserved(&Jobs::load(true)?, previous.local, &[previous.local])?,
            "previous listener failed to return"
        );
        finish_switch(next)?;
        control(&["start", EDGE_JOB])?;
        wait_ready(previous)?;
    } else if staged {
        ensure!(
            !Jobs::load(true)?.active(SOCKET),
            "staged socket still active"
        );
        finish_switch(next)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_set_includes_wildcards_and_mapped_addresses_only_on_the_selected_port() {
        for s in [
            "127.0.0.1:443",
            "[::1]:443",
            "0.0.0.0:443",
            "[::]:443",
            "[::ffff:127.0.0.1]:443",
        ] {
            assert!(overlaps(s.parse().unwrap(), 443), "{s}");
        }
        for s in [
            "127.0.0.2:443",
            "[::1]:80",
            "0.0.0.0:1443",
            "192.168.0.1:443",
        ] {
            assert!(!overlaps(s.parse().unwrap(), 443), "{s}");
        }
        let units = parse_units(
            "Listen=*:443 (Datagram)\nId=udp.socket\nActiveState=active\n\nId=a.socket\nActiveState=active\nListen=[::1]:443 (Stream)\nListen=127.0.0.1:443 (Stream)\n\nId=unused.socket\nListen=*:1443 (Stream)\nActiveState=inactive\n",
        );
        assert!(units["udp.socket"].listen.is_empty());
        assert_eq!(units["a.socket"].listen.len(), 2);
        assert!(!units["unused.socket"].active);
        assert!(units["unused.socket"].listen[0].ip().is_unspecified());
    }

    #[test]
    fn timeout_defaults_require_a_service_and_the_verified_effective_signal() {
        let installed = format!(
            "Id={EDGE_JOB}\nDropInPaths={TIMEOUT_DEFAULT}\nWatchdogSignal={}\nTimeoutStopFailureMode=abort\n",
            libc::SIGKILL
        );
        let verified = parse_with_default(&installed, |path| path == Path::new(TIMEOUT_DEFAULT));
        assert!(!verified[EDGE_JOB].overrides);
        assert!(parse_with_default(&installed, |_| false)[EDGE_JOB].overrides);
        for (name, overrides, mode, signal) in [
            (EDGE_JOB, TIMEOUT_DEFAULT, "abort", libc::SIGABRT),
            (EDGE_JOB, TIMEOUT_DEFAULT, "terminate", libc::SIGKILL),
            (SOCKET, TIMEOUT_DEFAULT, "abort", libc::SIGKILL),
            (
                ISSUER_JOB,
                "/etc/systemd/system/service.d/10-timeout-abort.conf",
                "abort",
                libc::SIGKILL,
            ),
            (
                EDGE_JOB,
                &format!("{TIMEOUT_DEFAULT} /etc/systemd/system/service.d/extra.conf"),
                "abort",
                libc::SIGKILL,
            ),
        ] {
            let units = parse_units(&format!(
                "DropInPaths={overrides}\nWatchdogSignal={signal}\nTimeoutStopFailureMode={mode}\nId={name}\n"
            ));
            assert!(units[name].overrides);
        }
    }

    #[test]
    fn kernel_tcp_rows_decode_both_families_and_exclude_established_peers() {
        for address in addresses(1443) {
            let ip = match address.ip() {
                IpAddr::V4(ip) => ip.octets().to_vec(),
                IpAddr::V6(ip) => ip.octets().to_vec(),
            };
            let encoded = ip
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&word| format!("{:08X}", u32::from_ne_bytes(word)))
                .collect::<String>();
            let row = format!("0: {encoded}:05A3 00000000:0000 0A 00:00 00:00 00 1001 0 12345");
            assert_eq!(tcp_listener(&row).unwrap(), Some((address, 1001)));
            assert_eq!(tcp_listener(&row.replace(" 0A ", " 01 ")).unwrap(), None);
        }
        assert!(tcp_listener("0: 0:0").is_err());
    }

    #[test]
    fn extra_dashboard_claim_is_loopback_only_and_never_duplicates_443() {
        let mut machine = crate::machine::policy::tests::fixture();
        machine.local.dashboard_443 = true;
        let socket = format!("{UNITS}/{SOCKET}");
        for (port, expected) in [
            (
                1443,
                &["127.0.0.1:1443", "[::1]:1443", "127.0.0.1:443", "[::1]:443"][..],
            ),
            (443, &["127.0.0.1:443", "[::1]:443"][..]),
        ] {
            machine.local.port = port;
            let docs = units(&machine);
            let streams = docs[&socket]
                .lines()
                .filter_map(|line| line.strip_prefix("ListenStream="))
                .collect::<Vec<_>>();
            assert_eq!(streams, expected);
        }
    }

    #[test]
    fn exact_loopback_only_and_no_access_to_homes_or_project_commands() {
        let mut machine = crate::machine::policy::tests::fixture();
        machine.local.port = 443;
        let docs = units(&machine);
        let socket = &docs[&format!("{UNITS}/{SOCKET}")];
        let addresses: Vec<_> = socket
            .lines()
            .filter_map(|line| line.strip_prefix("ListenStream="))
            .collect();
        assert_eq!(addresses, ["127.0.0.1:443", "[::1]:443"]);
        assert!(socket.contains("BindIPv6Only=ipv6-only\nReusePort=no"));
        for (name, user, action) in [(ISSUER_JOB, ISSUER, "__issuer"), (EDGE_JOB, EDGE, "__edge")] {
            let text = &docs[&format!("{UNITS}/{name}")];
            for required in [
                "NoNewPrivileges=yes",
                "CapabilityBoundingSet=",
                "ProtectHome=yes",
                if user == ISSUER {
                    "RestrictAddressFamilies=AF_UNIX"
                } else {
                    "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6"
                },
                &format!("User={user}"),
                &format!("ExecStart={EXECUTABLE} {action}"),
            ] {
                assert!(text.lines().any(|line| line == required), "{required}");
            }
        }
    }
}

#[cfg(test)]
#[test]
fn a_stale_socket_filename_is_not_a_ready_service() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("test issuer.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let uid = path.metadata().unwrap().uid();
    let path = path.to_str().unwrap();
    assert!(socket_ready(path, uid));
    assert!(!socket_ready(path, uid.wrapping_add(1)));
    let copy = listener.try_clone().unwrap();
    drop(listener);
    assert!(socket_ready(path, uid));
    drop(copy);
    let _similar = std::os::unix::net::UnixListener::bind(format!("{path} other")).unwrap();
    let _space = std::os::unix::net::UnixListener::bind(format!("{path} ")).unwrap();
    let _tab = std::os::unix::net::UnixListener::bind(format!("{path}\t")).unwrap();
    // A concurrent test can fork while the socket is open. Until its
    // close-on-exec copy is gone the listener genuinely is still live.
    let deadline = Instant::now() + Duration::from_secs(2);
    while socket_ready(path, uid) {
        assert!(Instant::now() < deadline, "stale socket reported ready");
        thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
#[test]
fn inactive_but_enabled_socket_conflicts_before_the_first_write() {
    let enabled = enabled_sockets(
        "relay.socket enabled disabled\nother.socket disabled enabled\nservice.service enabled enabled\nhost.socket enabled-runtime disabled",
    );
    assert_eq!(enabled, BTreeSet::from(["relay.socket", "host.socket"]));
    let mut jobs = Jobs {
        units: parse_units("Id=relay.socket\nActiveState=inactive\nListen=*:443 (Stream)\n"),
    };
    jobs.units.get_mut("relay.socket").unwrap().enabled = true;
    let error = jobs.check_port(443, &[]).unwrap_err().to_string();
    assert!(error.contains("relay.socket"));
}

#[cfg(test)]
#[test]
fn orphan_dropins_are_detected_before_job_creation() {
    let temp = tempfile::tempdir().unwrap();
    let orphan = temp.path().join("parcela-edge.service.d");
    fs::create_dir(&orphan).unwrap();
    fs::write(orphan.join("README"), "none").unwrap();
    reject_dropins(&orphan).unwrap();
    fs::write(orphan.join("spare.conf"), "[Service]\nUser=root\n").unwrap();
    assert!(reject_dropins(&orphan).is_err());
}
