//! Caddy owns these listeners until it unloads them. Remember their inode
//! only after a successful load. A replacement is never ours to reclaim.
use super::{Route, Session, proxy_dir};
use crate::state::{private, sockets};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
};

pub(crate) type Listeners = BTreeMap<PathBuf, private::Identity>;

pub(super) fn name(session: &Session, service: &str) -> String {
    format!("serve-{}-{service}", session.token)
}

pub(super) fn address(path: &Path) -> String {
    format!("unix/{}|0600", path.display())
}

fn identity(path: &Path) -> Result<Option<private::Identity>> {
    sockets::verify(path)?;
    let metadata = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // SAFETY: getuid has no pointers or failure case.
    ensure!(
        metadata.file_type().is_socket()
            && metadata.mode() & 0o777 == 0o600
            && metadata.uid() == unsafe { libc::getuid() },
        "expected a private, user-owned Tailscale socket: {}",
        path.display()
    );
    Ok(Some(private::Identity::read(path)?))
}

pub(super) fn current(state: &Path) -> Listeners {
    private::read_json::<crate::proxy::daemon::ProxyEvidence>(&proxy_dir(state).join("owner.json"))
        .ok()
        .filter(|owner| owner.child.alive())
        .map(|owner| owner.serve)
        .unwrap_or_default()
}

pub(super) fn available(listeners: &Listeners, path: &Path) -> bool {
    identity(path).is_ok_and(|id| id.as_ref() == listeners.get(path))
}

pub(super) fn capture(state: &Path, routes: &[Route], config: &Value) -> Result<Listeners> {
    let servers = &config["apps"]["http"]["servers"];
    let mut listeners = Listeners::new();
    for route in routes {
        let Some(ingress) = route.tailnet.as_ref().and_then(|tailnet| tailnet.ingress) else {
            continue;
        };
        for (endpoint, _) in &route.dials {
            let path = sockets::serve(state, ingress, &endpoint.service)?;
            let server = name(&route.session, &endpoint.service);
            if servers[server]["listen"][0] == address(&path)
                && let Ok(Some(id)) = identity(&path)
            {
                listeners.insert(path, id);
            }
        }
    }
    Ok(listeners)
}

/// Only needed after a dead Caddy. Normal reloads remove the sockets.
pub(crate) fn clean(listeners: &Listeners, admin: &Path) -> Result<()> {
    for (path, id) in listeners {
        if path.parent() == admin.parent()
            && path.file_name().is_some_and(|name| {
                name.len() == 24 && name.as_encoded_bytes().iter().all(u8::is_ascii_hexdigit)
            })
            && identity(path).is_ok_and(|current| current.as_ref() == Some(id))
            && UnixStream::connect(path).is_err_and(|e| e.kind() == ErrorKind::ConnectionRefused)
        {
            id.remove_socket(path)?;
        }
    }
    Ok(())
}

#[test]
fn only_reclaim_dead_listeners_with_matching_ownership() {
    use std::os::unix::{
        fs::{PermissionsExt, symlink},
        net::UnixListener,
    };
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let dir = temp.path().join("private");
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    private::directory(&dir).unwrap();
    let admin = dir.join("account-admin.sock");
    let path = dir.join("1234567890abcdef12345678");
    let moved = dir.join("moved");
    let bind = || {
        let listener = UnixListener::bind(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        listener
    };
    let listener = bind();
    let mut known = Listeners::new();
    assert!(!available(&known, &path));
    known.insert(path.clone(), private::Identity::read(&path).unwrap());
    assert!(available(&known, &path));
    clean(&known, &admin).unwrap();
    assert!(path.exists());
    super::close_fixture(listener);
    fs::rename(&path, &moved).unwrap();
    symlink(&moved, &path).unwrap();
    assert!(!available(&known, &path));
    clean(&known, &admin).unwrap();
    assert!(path.is_symlink());
    fs::remove_file(&path).unwrap();
    super::close_fixture(bind());
    assert!(!available(&known, &path));
    clean(&known, &admin).unwrap();
    assert!(path.exists());
    fs::rename(&moved, &path).unwrap();
    clean(&known, &admin).unwrap();
    assert!(!path.exists());
}
