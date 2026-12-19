//! A second, small allowlist. The account can endorse its own bindings and
//! the issuer can read them. The edge can neither create nor change a file.
use super::{Account, Name, valid_assignment};
use anyhow::{Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};
use uuid::Uuid;

fn entry(dir: &Path, uid: u32, gid: u32, binding: Uuid, name: &str) -> Result<bool> {
    let meta = fs::symlink_metadata(dir)?;
    ensure!(
        meta.is_dir() && meta.uid() == uid && meta.gid() == gid && meta.mode() & 0o7777 == 0o2750,
        "unsafe approvals directory"
    );
    #[cfg(target_os = "macos")]
    crate::machine::policy::macos::path_acl(dir, None, false)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(binding.to_string()))?;
    let m = file.metadata()?;
    ensure!(
        m.is_file()
            && m.nlink() == 1
            && m.uid() == uid
            && m.gid() == gid
            && m.mode() & 0o7777 == 0o640,
        "invalid approval owner or mode"
    );
    #[cfg(target_os = "macos")]
    crate::machine::policy::macos::file_acl(&file, None, false)?;
    let mut contents = Vec::new();
    file.take(256).read_to_end(&mut contents)?;
    Ok(contents == name.as_bytes())
}

pub(super) fn matches(owner: &Account, gid: u32, name: &str, binding: Uuid) -> Result<bool> {
    #[cfg(target_os = "macos")]
    owner.verify_container(&owner.approvals_root(), gid)?;
    entry(&owner.approvals(), owner.uid, gid, binding, name)
}

/// Lack of an endorsement while the first registration reply is still in
/// flight is pending, never permission to issue. Writes are create-only.
pub fn endorse(owner: &Account, gid: u32, name: &Name, dashboard: bool) -> Result<()> {
    ensure!(
        owner.uid == crate::machine::ipc::uid()
            && valid_assignment(owner.id, name.binding, &name.hostname, dashboard),
        "invalid assigned hostname"
    );
    let dir = owner.approvals();
    let path = dir.join(name.binding.to_string());
    if !path.try_exists()? {
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        tmp.write_all(name.hostname.as_bytes())?;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o640))?;
        tmp.as_file().sync_all()?;
        match tmp.persist_noclobber(path) {
            Ok(_) => File::open(&dir)?.sync_all()?,
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    ensure!(
        matches(owner, gid, &name.hostname, name.binding)?,
        "binding_changed"
    );
    Ok(())
}

#[test]
fn absence_links_and_mismatched_names_cannot_authorize() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o2750))?;
    let m = fs::metadata(dir)?;
    let id = Uuid::new_v4();
    let path = dir.join(id.to_string());
    let check = || entry(dir, m.uid(), m.gid(), id, "one.localhost");
    assert!(check().is_err());
    fs::write(&path, "one.localhost")?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640))?;
    assert!(check()?);
    fs::write(&path, "two.localhost")?;
    assert!(!check()?);
    fs::rename(&path, dir.join("moved"))?;
    std::os::unix::fs::symlink("moved", path)?;
    assert!(check().is_err());
    Ok(())
}
