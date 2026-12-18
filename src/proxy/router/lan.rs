//! The system relay has one Unix ingress per account. Different state
//! directories must never adopt or reclaim one another's listener.
use super::{Route, proxy_dir};
use crate::{
    proxy::{daemon::ProxyEvidence, relay::shared},
    state::private::{self, Identity},
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io::ErrorKind, net::Ipv4Addr, os::unix::net::UnixStream, path::Path};

#[derive(Serialize, Deserialize)]
pub(crate) struct Relay {
    ip: Ipv4Addr,
    alias: String,
    socket: Identity,
}

/// Save the actual listener identity after load, including on a partial load.
/// A rejected relay must never acquire evidence for an existing socket.
pub(super) fn capture(routes: &[Route], config: &Value) -> Option<Relay> {
    let servers = &config["apps"]["http"]["servers"];
    routes.iter().find_map(|route| {
        let share = route.lan.as_ref().filter(|share| share.lan_relay)?;
        let ip = share.lan?;
        let alias = share.lan_alias.as_ref()?;
        let path = shared::socket(ip, alias).ok()?;
        if servers[format!("lan-{ip}")]["listen"][0] != format!("unix/{}|0660", path.display()) {
            return None;
        }
        Some(Relay {
            ip,
            alias: alias.clone(),
            socket: Identity::read(&path).ok()?,
        })
    })
}

pub(crate) fn owned(state: &Path, ip: Ipv4Addr, path: &Path) -> bool {
    private::read_json::<ProxyEvidence>(&proxy_dir(state).join("owner.json")).is_ok_and(|owner| {
        owner.child.alive()
            && owner
                .lan
                .is_some_and(|relay| relay.ip == ip && relay.socket.matches(path))
    })
}

impl Relay {
    /// Call only after proving that this Caddy process died. Re-derive the
    /// target from the installed relay so state files cannot redirect unlink.
    pub(crate) fn clean(&self) -> Result<()> {
        if let Ok(path) = shared::socket(self.ip, &self.alias) {
            self.clean_at(&path)?;
        }
        Ok(())
    }

    fn clean_at(&self, path: &Path) -> Result<()> {
        if self.socket.matches(path)
            && UnixStream::connect(path)
                .is_err_and(|err| err.kind() == ErrorKind::ConnectionRefused)
        {
            self.socket.remove_socket(path)?;
        }
        Ok(())
    }
}

#[test]
fn reclaim_only_a_dead_matching_relay_socket() {
    use std::{fs, os::unix::net::UnixListener};
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().join("ingress.sock");
    let original = UnixListener::bind(&path).unwrap();
    let relay = Relay {
        ip: Ipv4Addr::new(192, 168, 1, 2),
        alias: "pat".into(),
        socket: Identity::read(&path).unwrap(),
    };
    relay.clean_at(&path).unwrap();
    assert!(path.exists(), "live listener removed");
    super::close_fixture(original);
    let saved = dir.path().join("original");
    fs::rename(&path, &saved).unwrap();
    super::close_fixture(UnixListener::bind(&path).unwrap());
    relay.clean_at(&path).unwrap();
    assert!(path.exists(), "replacement socket removed");
    relay.clean_at(&saved).unwrap();
    assert!(!saved.exists(), "dead matching socket left behind");
}
