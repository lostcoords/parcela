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

pub(super) fn gid() -> u32 {
    // SAFETY: getegid takes no arguments and cannot fail.
    unsafe { libc::getegid() }
}

/// For a machine issuer the administrator always retains ownership. The
/// signer reads through a dedicated group and cannot chmod the key file.
#[derive(Clone, Copy)]
pub(super) enum Access {
    Public(u32),
    Private(u32),
    SignerGroup(u32),
}

pub(super) fn signer_access(dir: &Path, signer_gid: u32) -> Result<Access> {
    directory(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if meta.uid() == 0 {
        ensure!(signer_gid != 0, "issuer requires its own non-root group");
        // Recheck as an administrator-owned tree. The primary group must
        // suffice to reach the key without relying on supplementary groups.
        checked_directory(dir, 0)?;
        for ancestor in dir.ancestors() {
            let meta = fs::symlink_metadata(ancestor)?;
            let search_bit = if meta.gid() == signer_gid {
                0o010
            } else {
                0o001
            };
            ensure!(
                meta.mode() & search_bit != 0,
                "issuer cannot traverse {}",
                ancestor.display()
            );
        }
        return Ok(Access::SignerGroup(signer_gid));
    }
    // A private unprivileged fixture can exercise the public API in one
    // account. Administrator maintenance can never take this branch.
    ensure!(
        uid() != 0 && meta.uid() == uid() && meta.mode() & 0o7777 == 0o700 && signer_gid == gid(),
        "invalid private issuer directory"
    );
    Ok(Access::Private(uid()))
}

/// An operator-owned tree can delegate read access to a specific service
/// identity. Non-root development tests may use their own private tree.
pub(super) fn directory(dir: &Path) -> Result<()> {
    checked_directory(dir, uid())
}

fn checked_directory(dir: &Path, owner: u32) -> Result<()> {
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
        let fixture = owner != 0 && ancestor != dir && meta.uid() == 0 && meta.mode() & 0o1000 != 0;
        ensure!(
            meta.is_dir()
                && (meta.uid() == 0 || meta.uid() == owner)
                && (fixture || meta.mode() & 0o022 == 0),
            "unsafe certificate directory {}",
            ancestor.display()
        );
        #[cfg(target_os = "macos")]
        if owner == 0 || ancestor == dir {
            crate::machine::policy::macos::path_acl(ancestor, None, false)?;
        }
    }
    Ok(())
}

pub(super) fn read(path: &Path, access: Access) -> Result<Vec<u8>> {
    let owner = match access {
        Access::Public(owner) | Access::Private(owner) => owner,
        Access::SignerGroup(_) => 0,
    };
    checked_directory(
        path.parent().context("missing certificate directory")?,
        owner,
    )?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    #[cfg(target_os = "macos")]
    crate::machine::policy::macos::file_acl(&file, None, false)?;
    let meta = file.metadata()?;
    let mode = meta.mode() & 0o7777;
    ensure!(
        meta.is_file()
            && meta.nlink() == 1
            && match access {
                Access::Private(owner) => meta.uid() == owner && matches!(mode, 0o400 | 0o600),
                Access::Public(owner) => meta.uid() == owner && mode & 0o7022 == 0,
                Access::SignerGroup(group) =>
                    meta.uid() == 0 && meta.gid() == group && mode == 0o440,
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
pub(super) fn write(path: &Path, bytes: &[u8], access: Access, replace: bool) -> Result<()> {
    let dir = path.parent().context("missing certificate directory")?;
    directory(dir)?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    #[cfg(target_os = "macos")]
    crate::machine::policy::macos::file_acl(tmp.as_file(), None, false)?;
    tmp.write_all(bytes)?;
    let mode = match access {
        Access::Private(owner) if owner == uid() => 0o400,
        Access::Public(owner) if owner == uid() => 0o444,
        Access::SignerGroup(group) if uid() == 0 && group != 0 => {
            // Keep mode 0600 until group ownership is correct.
            fchown(tmp.as_file(), None, Some(group))?;
            0o440
        }
        _ => anyhow::bail!("unexpected certificate writer"),
    };
    tmp.as_file()
        .set_permissions(Permissions::from_mode(mode))?;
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

#[cfg(all(test, target_os = "macos"))]
#[test]
fn certificate_material_refuses_acl_drift_without_mode_changes() -> Result<()> {
    use crate::machine::policy::macos;
    let recipient = macos::kernel_uuid(uid())?;
    for directory_grant in [false, true] {
        let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize()?)?;
        let path = dir.path().join("key.pem");
        let access = Access::Private(uid());
        write(&path, b"private", access, false)?;
        assert_eq!(read(&path, access)?, b"private");
        let file = File::open(if directory_grant { dir.path() } else { &path })?;
        let mode = file.metadata()?.mode();
        macos::grant(&file, recipient, directory_grant)?;
        assert_eq!(mode, file.metadata()?.mode());
        assert!(read(&path, access).is_err());
    }
    Ok(())
}
