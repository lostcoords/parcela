//! Files only this user can read: private directories, atomic writes, advisory locks and the
//! identity of a file or socket, so Parcela never removes one it did not create.
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::{
        fd::AsRawFd,
        unix::ffi::OsStrExt,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::Path,
    time::UNIX_EPOCH,
};
use uuid::Uuid;

pub fn directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?,
        Err(e) => return Err(e.into()),
    }
    existing_directory(path)
}
pub fn existing_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    // SAFETY: getuid has no pointers or failure case.
    ensure!(
        metadata.is_dir()
            && metadata.uid() == unsafe { libc::getuid() }
            && metadata.mode() & 0o077 == 0,
        "{} must be a real, user-owned private directory (700)",
        path.display()
    );
    Ok(())
}
/// Only update an existing marker created by the owner. Older runs have none.
pub fn mark_activity(runtime: &Path) {
    let path = runtime.join("activity");
    if let Ok(marker) = open_private(&path, false) {
        let _ = marker.set_modified(std::time::SystemTime::now());
    }
}
fn file(path: &Path) -> Result<File> {
    open_private(path, true)
}
fn open_private(path: &Path, create: bool) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    check_private_file(path, file)
}

/// Read-only credentials may have mode 0400. Check the open file rather
/// than trusting metadata collected before opening a potentially new path.
pub(crate) fn credential(path: &Path) -> Result<File> {
    existing_directory(path.parent().context("credential directory missing")?)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let file = check_private_file(path, file)?;
    let meta = file.metadata()?;
    ensure!(
        meta.nlink() == 1 && matches!(meta.mode() & 0o7777, 0o400 | 0o600),
        "credential must be private"
    );
    Ok(file)
}

fn check_private_file(path: &Path, file: File) -> Result<File> {
    let metadata = file.metadata()?;
    // SAFETY: getuid has no pointers or failure case.
    ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::getuid() }
            && metadata.mode() & 0o077 == 0,
        "{} must be a user-owned private regular file (600)",
        path.display()
    );
    Ok(file)
}
/// The kernel releases this lock on exit/crash. Never signal a persisted PID.
pub struct Lock {
    file: File,
}
impl Drop for Lock {
    fn drop(&mut self) {
        // A concurrent fork briefly duplicates even close-on-exec files.
        // Unlock the open file description when the owner releases it,
        // without waiting for an unrelated child to exec.
        let _ = self.file.unlock();
    }
}
impl Lock {
    /// Hold a lease on an already validated file or directory. Explicit
    /// release on Drop also covers short-lived duplicates inherited by fork.
    pub(crate) fn shared(file: File) -> Result<Self> {
        file.try_lock_shared()?;
        Ok(Self { file })
    }

    pub(crate) fn shared_at(path: &Path) -> Result<Self> {
        Self::shared(file(path)?)
    }

    pub(crate) fn exclusive(file: File) -> Result<Self> {
        file.try_lock()?;
        Ok(Self { file })
    }

    pub fn identity(&self) -> Result<Identity> {
        Ok(Identity::from_metadata(&self.file.metadata()?))
    }
    pub fn acquire(path: &Path) -> Result<Self> {
        Self::try_acquire(path)?.with_context(|| {
            format!(
                "operation already owned by another process: {}",
                path.display()
            )
        })
    }
    pub fn try_acquire(path: &Path) -> Result<Option<Self>> {
        Self::try_lock(file(path)?)
    }
    pub(crate) fn acquire_existing(path: &Path) -> Result<Self> {
        Self::try_lock(open_private(path, false)?)?.context("ownership lock is busy")
    }
    fn try_lock(file: File) -> Result<Option<Self>> {
        // SAFETY: fd is held by file; flock does not retain a pointer.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(Some(Self { file }));
        }
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::WouldBlock {
            return Ok(None);
        }
        Err(error.into())
    }
    pub fn wait(path: &Path) -> Result<Self> {
        Self::wait_for(path, std::time::Duration::from_secs(5))
    }
    pub fn wait_for(path: &Path, timeout: std::time::Duration) -> Result<Self> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match Self::acquire(path) {
                Ok(lock) => return Ok(lock),
                Err(error) if std::time::Instant::now() >= deadline => return Err(error),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(25)),
            }
        }
    }
}
pub fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    write_bytes(path, &serde_json::to_vec_pretty(value)?)
}
pub fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    write_mode(path, bytes, 0o600)
}
/// A private script, executable from the moment it appears at `path`.
pub fn write_executable(path: &Path, bytes: &[u8]) -> Result<()> {
    write_mode(path, bytes, 0o700)
}
fn write_mode(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let parent = path.parent().context("file needs a parent directory")?;
    directory(parent)?;
    if path.exists() {
        drop(file(path)?);
    }
    let temporary = parent.join(format!(".{}.tmp", Uuid::new_v4()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}
/// Rename a staged entry without replacing an existing destination.
pub(crate) fn publish(source: &Path, destination: &Path) -> Result<()> {
    let from = std::ffi::CString::new(source.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(destination.as_os_str().as_bytes())?;
    // SAFETY: both paths are valid NUL-terminated strings; the syscall never replaces a destination.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } as i64;
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } as i64;
    ensure!(
        result == 0,
        "publish {} without replacement: {}",
        destination.display(),
        std::io::Error::last_os_error()
    );
    File::open(destination.parent().context("destination needs a parent")?)?.sync_all()?;
    Ok(())
}

/// Pin a directory across renames and system restarts.
pub(crate) fn stable_identity(metadata: &fs::Metadata) -> String {
    // Device numbers can change at reboot. Birth time survives a rename and
    // distinguishes reused inode numbers. Without it we only guard path reuse.
    let inode = metadata.ino();
    match metadata
        .created()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
    {
        Some(created) => format!("born:{inode}:{}", created.as_nanos()),
        None => format!("device:{}:{inode}", metadata.dev()),
    }
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&read_bytes(path, 4_000_000)?)?)
}

pub(crate) fn read_bytes(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    // SAFETY: getuid has no pointers or failure case.
    ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::getuid() }
            && metadata.mode() & 0o077 == 0
            && metadata.len() < limit,
        "invalid private metadata: {}",
        path.display()
    );
    use std::io::Read;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    ensure!(
        (bytes.len() as u64) < limit,
        "private metadata exceeds size limit"
    );
    Ok(bytes)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Identity {
    device: u64,
    inode: u64,
}
impl Identity {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }
    pub fn read(path: &Path) -> Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        ensure!(
            !metadata.file_type().is_symlink(),
            "identity cannot refer to a symlink"
        );
        Ok(Self::from_metadata(&metadata))
    }
    /// Device numbers can change across boots; the caller must prove the old boot ended.
    pub(crate) fn same_inode(&self, other: &Self) -> bool {
        self.inode == other.inode
    }
    pub fn matches(&self, path: &Path) -> bool {
        Self::read(path).is_ok_and(|actual| actual == *self)
    }
    pub fn locked(&self, path: &Path) -> Result<bool> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.mode() & 0o077 == 0,
            "invalid ownership lock"
        );
        ensure!(
            *self == Self::from_metadata(&metadata),
            "ownership lock was replaced"
        );
        // SAFETY: the file owns the descriptor throughout the nonblocking lock probe.
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) };
        if result == 0 {
            file.unlock()?;
            return Ok(false);
        }
        let error = std::io::Error::last_os_error();
        ensure!(
            error.kind() == std::io::ErrorKind::WouldBlock,
            "cannot inspect ownership lock: {error}"
        );
        Ok(true)
    }
    pub fn remove_socket(&self, path: &Path) -> Result<()> {
        use std::os::unix::fs::FileTypeExt;
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        ensure!(
            metadata.file_type().is_socket() && *self == Self::from_metadata(&metadata),
            "socket was replaced; preserving {}",
            path.display()
        );
        fs::remove_file(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inherited_directory_handle_cannot_extend_maintenance() -> Result<()> {
        let root = tempfile::tempdir()?;
        let open = || File::open(root.path());
        let read = Lock::shared(open()?)?;
        let _copy = read.file.try_clone()?;
        let other = Lock::shared(open()?)?;
        assert!(Lock::exclusive(open()?).is_err());
        drop(read);
        assert!(Lock::exclusive(open()?).is_err());
        drop(other);
        let write = Lock::exclusive(open()?)?;
        let _writer_copy = write.file.try_clone()?;
        assert!(Lock::shared(open()?).is_err());
        drop(write);
        Lock::shared(open()?)?;
        Ok(())
    }

    #[test]
    fn a_temporary_descriptor_copy_cannot_extend_a_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("owner.lock");
        let owner = Lock::acquire(&path).unwrap();
        let copy = owner.file.try_clone().unwrap();
        assert!(Lock::try_acquire(&path).unwrap().is_none());
        drop(owner);
        let next = Lock::acquire(&path).unwrap();
        drop(copy);
        assert!(Lock::try_acquire(&path).unwrap().is_none());
        drop(next);
    }
}
