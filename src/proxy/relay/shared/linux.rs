//! Installation uses a fixed socket-activated service. Only systemd owns TCP
//! 443. Account Caddy binds its own Unix socket beneath a provisioned directory.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    net::Ipv4Addr,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    process::Command,
};

const ROOT: &str = "/usr/local/libexec/parcela-lan";
const MAP: &str = "/usr/local/libexec/parcela-lan/map.json";
const RUN: &str = "/run/parcela-lan";

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Map {
    version: u8,
    pub interface: String,
    pub address: Ipv4Addr,
    pub accounts: Vec<Account>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Account {
    pub uid: u32,
    pub alias: String,
}

impl Map {
    fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "unsupported shared LAN map version");
        ensure!(
            super::super::plain_name(&self.interface) && self.interface.len() < libc::IFNAMSIZ,
            "invalid LAN interface"
        );
        ensure!(
            crate::share::private_network(self.address),
            "LAN binding requires a private address"
        );
        ensure!(
            (1..=128).contains(&self.accounts.len()),
            "expected 1–128 LAN accounts"
        );
        let (mut ids, mut aliases) = (HashSet::new(), HashSet::new());
        for Account { uid, alias } in &self.accounts {
            ensure!(
                *uid != 0 && *uid != u32::MAX && ids.insert(uid),
                "invalid or duplicate LAN UID {uid}"
            );
            ensure!(
                alias.len() <= 20
                    && alias.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                    && alias
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                    && aliases.insert(alias),
                "invalid or duplicate LAN alias {alias:?}"
            );
        }
        Ok(())
    }

    pub fn attached(&self) -> bool {
        crate::share::interfaces()
            .iter()
            .any(|(name, ip)| name == &self.interface && self.address == *ip)
    }

    fn read(path: &Path) -> Result<Self> {
        ensure!(
            path.is_absolute(),
            "provide an absolute path to the shared LAN map"
        );
        for component in path.ancestors() {
            let info = fs::symlink_metadata(component)
                .with_context(|| format!("read {}", component.display()))?;
            ensure!(
                info.uid() == 0
                    && info.mode() & 0o022 == 0
                    && if component == path {
                        info.is_file() && info.len() <= 65536
                    } else {
                        info.is_dir()
                    },
                "shared LAN map must be a small root-owned file under trusted directories: {}",
                component.display()
            );
        }
        let map: Self = serde_json::from_slice(&fs::read(path)?)?;
        map.validate()?;
        Ok(map)
    }

    pub fn installed() -> Result<Self> {
        Self::read(Path::new(MAP))
            .context("check parcela relay status and the installed shared LAN map")
    }

    pub(super) fn active(&self) -> Result<()> {
        ensure!(
            self.attached(),
            "shared LAN interface has lost its configured address"
        );
        ensure!(enabled(), "shared LAN socket disabled");
        let active = Self::read(Path::new("/run/parcela-lan/listening"))
            .context("shared LAN socket inactive")?;
        ensure!(
            self == &active,
            "shared LAN activation differs from the installed map"
        );
        Ok(())
    }
}

pub(super) fn target(uid: u32) -> PathBuf {
    Path::new(RUN).join(uid.to_string()).join("ingress.sock")
}

fn directory(uid: u32) -> Result<fs::Metadata> {
    let dir = fs::symlink_metadata(Path::new(RUN).join(uid.to_string()))?;
    ensure!(
        dir.is_dir()
            && dir.uid() == uid
            && dir.mode() & 0o7777 == 0o2710
            && dir.gid() != 0
            && dir.gid() == fs::symlink_metadata(RUN)?.gid(),
        "invalid LAN socket directory for UID {uid}"
    );
    Ok(dir)
}

pub(super) fn check_socket(uid: u32) -> Result<()> {
    let dir = directory(uid)?;
    let info = fs::symlink_metadata(target(uid)).context("LAN TLS socket unavailable")?;
    ensure!(
        info.file_type().is_socket()
            && info.uid() == uid
            && info.gid() == dir.gid()
            && info.mode() & 0o777 == 0o660,
        "invalid LAN TLS socket ownership or permissions"
    );
    Ok(())
}

pub fn socket(ip: Ipv4Addr, alias: &str) -> Result<PathBuf> {
    let map = Map::installed()?;
    map.active()?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        ip == map.address
            && map
                .accounts
                .iter()
                .any(|a| a.uid == uid && a.alias == alias),
        "LAN alias, account or interface does not match installed relay"
    );
    directory(uid)?;
    if !matches!(fs::symlink_metadata(target(uid)), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
    {
        check_socket(uid)?;
    }
    Ok(target(uid))
}

fn enabled() -> bool {
    Path::new("/etc/systemd/system/multi-user.target.wants/parcela-lan.socket").exists()
}

pub fn status() -> Option<Value> {
    if !Path::new(ROOT).exists() {
        return None;
    }
    let map = match Map::installed() {
        Ok(map) => map,
        Err(e) => return Some(json!({"active":false,"detail":format!("{e:#}")})),
    };
    let enabled = enabled();
    let active = map.active().is_ok();
    let label = if active { "listening" } else { "inactive" };
    Some(
        json!({"active":active,"enabled":enabled,"version":map.version,"address":map.address,"interface":map.interface,"port":443,
        "detail":format!("{label} on {}:443 ({})",map.address,map.interface)}),
    )
}

fn units(map: &Map) -> (String, String) {
    let mut dirs = String::new();
    for user in &map.accounts {
        dirs.push_str(&format!(
            "ExecStartPre=/usr/bin/install -d -o {} -g parcela-lan -m 2710 /run/parcela-lan/{}\n",
            user.uid, user.uid
        ));
    }
    let socket = format!(
        "[Unit]
Description=Parcela shared LAN TLS ingress
DefaultDependencies=no
Before=shutdown.target
Conflicts=shutdown.target
Wants=network-online.target
After=network-online.target

[Socket]
ListenStream={}:443
BindToDevice={}
FreeBind=no
ExecStartPre=/usr/bin/install -d -o root -g parcela-lan -m 0755 /run/parcela-lan
{dirs}ExecStartPost=/usr/bin/install -m 0644 {MAP} /run/parcela-lan/listening
ExecStopPost=/usr/bin/rm -f /run/parcela-lan/listening

[Install]
WantedBy=multi-user.target
",
        map.address, map.interface
    );
    let service = format!(
        "[Unit]
Description=Parcela shared LAN dispatch
BindsTo=parcela-lan.socket
After=parcela-lan.socket

[Service]
ExecStart={ROOT}/parcela __shared-lan
StandardInput=socket
StandardOutput=null
StandardError=journal
User=parcela-lan
Group=parcela-lan
NoNewPrivileges=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectSystem=strict
ProtectHome=yes
CapabilityBoundingSet=
RestrictAddressFamilies=AF_UNIX AF_NETLINK
RestrictSUIDSGID=yes
LockPersonality=yes
TasksMax=700
"
    );
    (socket, service)
}

pub fn install(path: &Path) -> Result<()> {
    let map = Map::read(path)?;
    ensure!(
        map.attached(),
        "{} does not hold {}",
        map.interface,
        map.address
    );
    ensure!(
        Path::new("/run/systemd/system").is_dir(),
        "shared LAN requires systemd"
    );
    ensure!(
        !Path::new(ROOT).try_exists()?,
        "remove the existing shared LAN relay before changing its map"
    );
    for account in &map.accounts {
        ensure!(
            Command::new("/usr/bin/getent")
                .args(["passwd", &account.uid.to_string()])
                .output()?
                .status
                .success(),
            "unknown UID {}",
            account.uid
        );
    }
    let (socket, service) = units(&map);
    let exe = std::env::current_exe()?;
    let serialized = serde_json::to_string(&map)?;
    let accounts = map
        .accounts
        .iter()
        .map(|a| a.uid.to_string())
        .collect::<Vec<_>>();
    let mut args = vec![
        exe.to_str().context("non-UTF-8 binary path")?,
        serialized.as_str(),
        socket.as_str(),
        service.as_str(),
    ];
    args.extend(accounts.iter().map(String::as_str));
    super::super::sudo(include_str!("install.sh"), &args)
}

pub fn uninstall() -> Result<()> {
    let map = Map::installed()?;
    let (socket, service) = units(&map);
    let accounts = map
        .accounts
        .iter()
        .map(|a| a.uid.to_string())
        .collect::<Vec<_>>();
    let mut args = vec![socket.as_str(), service.as_str()];
    args.extend(accounts.iter().map(String::as_str));
    super::super::sudo(include_str!("uninstall.sh"), &args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> Map {
        serde_json::from_str(r#"{"version":1,"interface":"eth0","address":"192.168.0.4","accounts":[{"uid":1001,"alias":"alice"},{"uid":1002,"alias":"bob"}]}"#).unwrap()
    }

    #[test]
    fn maps_are_private_unambiguous_and_bounded() {
        map().validate().unwrap();
        for alias in [
            "",
            "Alice",
            "alice-blue",
            "123",
            "has space",
            "a.b",
            "bob",
            "abc123456789012345678",
        ] {
            let mut m = map();
            m.accounts[0].alias = alias.into();
            assert!(m.validate().is_err(), "{alias}");
        }
        for uid in [0, 1002, u32::MAX] {
            let mut m = map();
            m.accounts[0].uid = uid;
            assert!(m.validate().is_err());
        }
        let mut m = map();
        m.address = "8.8.8.8".parse().unwrap();
        assert!(m.validate().is_err());
        m = map();
        m.interface = "en0\nExecStart=/evil".into();
        assert!(m.validate().is_err());
        m = map();
        m.version = 2;
        assert!(m.validate().is_err());
    }

    #[test]
    fn socket_is_scoped_and_dispatcher_unprivileged() {
        let (socket, service) = units(&map());
        assert!(socket.contains("ListenStream=192.168.0.4:443\nBindToDevice=eth0\n"));
        assert_eq!(socket.matches("ListenStream=").count(), 1);
        assert!(service.contains("\nUser=parcela-lan\n"));
        assert!(service.contains("StandardInput=socket"));
        assert!(service.contains("NoNewPrivileges=yes"));
        assert_ne!(target(1001), target(1002));
    }
}
