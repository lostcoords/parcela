//! Ask PID 1 to own the listeners, including on the default high port. The
//! same boot path is used for explicit 443. No executable gains capabilities.
use super::{
    activation::addresses,
    command,
    files::{self, Documents, Links},
    identities::{EDGE, ISSUER},
    policy::*,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, HashSet},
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
pub const SWITCH: &str = "/var/lib/parcela/switching";
pub const TMPFILES: &str = "/etc/tmpfiles.d/parcela.conf";

pub fn units(port: u16) -> Documents {
    let socket = format!(
        "[Unit]
Description=Parcela loopback HTTPS

[Socket]
ListenStream=127.0.0.1:{port}
ListenStream=[::1]:{port}
BindIPv6Only=ipv6-only
ReusePort=no
Service={EDGE_JOB}

[Install]
WantedBy=sockets.target
"
    );
    let edge = service(
        EDGE,
        "__edge",
        &format!("Requires={SOCKET}\nWants={ISSUER_JOB}\nAfter={SOCKET} {ISSUER_JOB}\n"),
        &format!("{EDGE_STATE} {RUNTIME}/edge"),
    );
    let issuer = service(ISSUER, "__issuer", "", &format!("{RUNTIME}/issuer"));
    BTreeMap::from([
        (format!("{UNITS}/{SOCKET}"), socket),
        (format!("{UNITS}/{EDGE_JOB}"), edge),
        (format!("{UNITS}/{ISSUER_JOB}"), issuer),
    ])
}

fn service(role: &str, action: &str, dependencies: &str, writable: &str) -> String {
    let network = if role == EDGE {
        "RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6\nIPAddressDeny=any\nIPAddressAllow=localhost"
    } else {
        "RestrictAddressFamilies=AF_UNIX"
    };
    format!(
        "[Unit]
Description=Parcela {role}
After=systemd-tmpfiles-setup.service
ConditionPathExists={POLICY}
ConditionPathExists=!{SWITCH}
{dependencies}
[Service]
Type=exec
User={role}
Group={role}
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
{network}
ReadWritePaths={writable}

[Install]
WantedBy=multi-user.target
"
    )
}

pub fn links() -> Links {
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
    links
}

pub fn runtime(machine: &Machine) -> String {
    let mut text = format!(
        "d {RUNTIME} 0755 root root -\nd {RUNTIME}/edge 0755 {EDGE} {EDGE} -\nd {RUNTIME}/issuer 2750 {ISSUER} {EDGE} -\n"
    );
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
    let mut units = BTreeMap::new();
    for block in output.split("\n\n") {
        let mut unit = Unit::default();
        let mut name = "";
        for (key, value) in block.lines().filter_map(|line| line.split_once('=')) {
            match key {
                "Id" => name = value,
                "ActiveState" => {
                    unit.active = matches!(value, "active" | "activating" | "reloading")
                }
                "FragmentPath" => unit.path = value.into(),
                "DropInPaths" => unit.overrides = !value.is_empty(),
                "Listen" => unit.listen.extend(network_stream(value)),
                _ => {}
            }
        }
        if !name.is_empty() {
            units.insert(name.to_owned(), unit);
        }
    }
    units
}

pub struct Jobs {
    units: BTreeMap<String, Unit>,
}

impl Jobs {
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
            "--property=Id,ActiveState,Listen,FragmentPath,DropInPaths",
            "--",
        ];
        query.extend(
            loaded
                .lines()
                .filter_map(|line| line.split_whitespace().next())
                .filter(|name| name.ends_with(".socket") || name.starts_with("parcela-")),
        );
        // Include inactive fragments on disk as well: an operator's disabled
        // override is not ours to replace even when no process is running.
        for name in files
            .lines()
            .filter_map(|line| line.split_whitespace().next())
        {
            if JOBS.contains(&name) && !query.contains(&name) {
                query.push(name);
            }
        }
        let units = if query.len() == 3 {
            BTreeMap::new()
        } else {
            parse_units(&command("systemctl", &query)?)
        };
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

    pub fn check_port(&self, port: u16, owned: &[u16]) -> Result<bool> {
        let pair = addresses(port);
        let existing = owned.contains(&port)
            && self.active(SOCKET)
            && self.units[SOCKET].listen.len() == 2
            && pair
                .iter()
                .all(|address| self.units[SOCKET].listen.contains(address));
        for (name, unit) in self.units.iter().filter(|(_, u)| u.active) {
            if name == SOCKET && existing {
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
                let mut fields = row.split_whitespace().skip(3);
                fields.next() == Some("00010000")
                    && fields.next() == Some("0001")
                    && fields.next() == Some("01")
                    && fields.nth(1) == Some(path)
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
    while Instant::now() < deadline {
        if sockets_ready(machine) {
            let jobs = Jobs::load(true)?;
            if jobs.ready(machine) && jobs.check_port(machine.local.port, &[machine.local.port])? {
                return Ok(());
            }
        }
        thread::sleep(Duration::from_millis(100));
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
    for (word, encoded) in bytes.chunks_exact_mut(4).zip(ip.as_bytes().chunks_exact(8)) {
        word.copy_from_slice(
            &u32::from_str_radix(std::str::from_utf8(encoded)?, 16)?.to_ne_bytes(),
        );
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

/// A failed full-pair bind must leave the previous policy and listening job
/// intact. Never enable one family or silently choose a second port.
pub fn reserve(next: &Machine, old: Option<&Machine>) -> Result<()> {
    files::write(Path::new(SWITCH), "listener handover\n", 0o600, 0)?;
    if old.is_some() {
        control(&["stop", SOCKET, EDGE_JOB])?;
    }
    let result = start_socket(next.local.port);
    if let (Err(error), Some(previous)) = (&result, old) {
        control(&["stop", SOCKET, EDGE_JOB])?;
        start_socket(previous.local.port).with_context(|| {
            format!("new listener failed ({error}); previous listener restoration also failed")
        })?;
        files::remove(Path::new(SWITCH))?;
        control(&["start", EDGE_JOB])?;
    }
    result
}

fn start_socket(port: u16) -> Result<()> {
    for (path, text) in units(port) {
        files::write(Path::new(&path), &text, 0o644, 0)?;
    }
    control(&["daemon-reload"])?;
    control(&["start", SOCKET])?;
    ensure!(
        Jobs::load(true)?.check_port(port, &[port])?,
        "systemd did not reserve both listeners"
    );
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
    fn kernel_tcp_rows_decode_both_families_and_exclude_established_peers() {
        for address in addresses(1443) {
            let ip = match address.ip() {
                IpAddr::V4(ip) => ip.octets().to_vec(),
                IpAddr::V6(ip) => ip.octets().to_vec(),
            };
            let encoded = ip
                .chunks_exact(4)
                .map(|b| format!("{:08X}", u32::from_ne_bytes(b.try_into().unwrap())))
                .collect::<String>();
            let row = format!("0: {encoded}:05A3 00000000:0000 0A 00:00 00:00 00 1001 0 12345");
            assert_eq!(tcp_listener(&row).unwrap(), Some((address, 1001)));
            assert_eq!(tcp_listener(&row.replace(" 0A ", " 01 ")).unwrap(), None);
        }
        assert!(tcp_listener("0: 0:0").is_err());
    }

    #[test]
    fn exact_loopback_only_and_no_access_to_homes_or_project_commands() {
        let docs = units(443);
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
    let path = temp.path().join("issuer.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let uid = path.metadata().unwrap().uid();
    let path = path.to_str().unwrap();
    assert!(socket_ready(path, uid));
    assert!(!socket_ready(path, uid.wrapping_add(1)));
    drop(listener);
    assert!(!socket_ready(path, uid));
}
