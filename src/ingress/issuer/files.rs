//! Machine material lives under a protected directory tree. In particular
//! the admin never writes through a directory controlled by the signer.
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File, OpenOptions, Permissions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, fchown},
    path::{Component, Path},
};
use tempfile::NamedTempFile;

const MAX_PEM: u64 = 128 * 1024;

pub(super) fn uid() -> u32 {
    // SAFETY: geteuid takes no arguments and cannot fail.
    unsafe { libc::geteuid() }
}

/// An operator-owned tree can delegate read access to a specific service
/// identity. Non-root development tests may use their own private tree.
pub(super) fn directory(dir: &Path) -> Result<()> {
    ensure!(
        dir.is_absolute()
            && dir
                .components()
                .all(|c| matches!(c, Component::RootDir | Component::Normal(_))),
        "machine directory must be absolute and free of parent traversal"
    );
    for ancestor in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = fs::symlink_metadata(ancestor)?;
        // A sticky, root-owned temp ancestor is acceptable for a private
        // unprivileged fixture. Never write an admin key in such a tree.
        let fixture = uid() != 0 && ancestor != dir && meta.uid() == 0 && meta.mode() & 0o1000 != 0;
        ensure!(
            meta.is_dir()
                && (meta.uid() == 0 || meta.uid() == uid())
                && (fixture || meta.mode() & 0o022 == 0),
            "unsafe certificate directory {}",
            ancestor.display()
        );
    }
    Ok(())
}

pub(super) fn read(path: &Path, owner: u32, private: bool) -> Result<Vec<u8>> {
    directory(path.parent().context("missing certificate directory")?)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    let mode = meta.mode() & 0o7777;
    ensure!(
        meta.is_file()
            && meta.uid() == owner
            && meta.nlink() == 1
            && if private {
                matches!(mode, 0o400 | 0o600)
            } else {
                mode & 0o7022 == 0
            },
        "unsafe certificate file ownership, type or permissions"
    );
    let mut bytes = Vec::new();
    file.take(MAX_PEM + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_PEM, "oversized certificate file");
    Ok(bytes)
}

/// Commit a complete PEM bundle in a single rename. Only rotation may
/// explicitly replace the previously inspected intermediate.
pub(super) fn write(
    path: &Path,
    bytes: &[u8],
    owner: u32,
    private: bool,
    replace: bool,
) -> Result<()> {
    let dir = path.parent().context("missing certificate directory")?;
    directory(dir)?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file()
        .set_permissions(Permissions::from_mode(if private { 0o400 } else { 0o444 }))?;
    if owner != uid() {
        fchown(tmp.as_file(), Some(owner), None)?;
    }
    tmp.as_file().sync_all()?;
    if replace {
        tmp.persist(path)?;
    } else {
        tmp.persist_noclobber(path)?;
    }
    File::open(dir)?.sync_all()?;
    Ok(())
}

pub(super) fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}
