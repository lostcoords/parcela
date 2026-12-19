//! One account agent owns a directory descriptor and its nonblocking lock.
//! Never open a credential by concatenating untrusted path components.
use rustix::{
    fs::{
        AtFlags, Mode, OFlags, RenameFlags, mkdirat, open, openat, renameat, renameat_with, statat,
        unlinkat,
    },
    io::Errno,
    process::{geteuid, getuid},
};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, Metadata},
    io::{self, Error, ErrorKind, Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

pub(super) const DIR: &str = "passkeys";
pub(super) const DATA: &str = "credentials";
pub(super) const NEXT: &str = "pending-write";
const MAX_BYTES: u64 = 4 * 1024 * 1024;

fn ensure(ok: bool) -> io::Result<()> {
    ok.then_some(())
        .ok_or_else(|| ErrorKind::InvalidData.into())
}

fn flags() -> OFlags {
    OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK
}

fn directory(parent: &File, name: &Path) -> io::Result<File> {
    Ok(openat(
        parent,
        name,
        flags() | OFlags::DIRECTORY | OFlags::RDONLY,
        Mode::empty(),
    )?
    .into())
}

fn private(metadata: &Metadata, mode: u32) -> io::Result<()> {
    let owner = getuid();
    ensure(
        owner == geteuid() && owner.as_raw() == metadata.uid() && metadata.mode() & 0o7777 == mode,
    )
}

fn state_directory(path: &Path) -> io::Result<File> {
    let mut components = path.components();
    ensure(components.next() == Some(Component::RootDir))?;
    let mut parent = File::from(open(
        "/",
        flags() | OFlags::DIRECTORY | OFlags::RDONLY,
        Mode::empty(),
    )?);
    let Some(Component::Normal(leaf)) = components.next_back() else {
        return Err(ErrorKind::InvalidInput.into());
    };
    for part in components {
        let Component::Normal(name) = part else {
            return Err(ErrorKind::InvalidInput.into());
        };
        // Installed ancestors can grant search without listing. Keep each
        // step pinned and refuse links. Only the private leaf needs sync.
        #[cfg(target_os = "linux")]
        let access = OFlags::PATH;
        #[cfg(not(target_os = "linux"))]
        let access = OFlags::RDONLY;
        parent = File::from(openat(
            &parent,
            name,
            OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW | access,
            Mode::empty(),
        )?);
    }
    let parent = directory(&parent, leaf.as_ref())?;
    private(&parent.metadata()?, 0o700)?;
    Ok(parent)
}

fn absent(dir: &File, name: &str) -> io::Result<()> {
    match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Err(Errno::NOENT) => Ok(()),
        Err(e) => Err(e.into()),
        Ok(_) => Err(ErrorKind::AlreadyExists.into()),
    }
}

fn regular(file: &File) -> io::Result<()> {
    let m = file.metadata()?;
    private(&m, 0o600)?;
    ensure(m.is_file() && m.nlink() == 1 && m.len() <= MAX_BYTES)
}

pub(super) struct Files {
    state: PathBuf,
    dir: File,
    digest: Option<[u8; 32]>,
}

impl Files {
    pub(super) fn initialize(path: &Path, data: &[u8]) -> io::Result<Self> {
        let parent = state_directory(path)?;
        mkdirat(&parent, DIR, Mode::RWXU)?;
        parent.sync_all()?;
        let mut files = Self::lock(path, &parent)?;
        absent(&files.dir, DATA)?;
        files.publish(data)?;
        Ok(files)
    }

    pub(super) fn open(path: &Path) -> io::Result<(Self, Vec<u8>)> {
        let parent = state_directory(path)?;
        let mut files = Self::lock(path, &parent)?;
        // A write interrupted before rename must never restore the previous
        // binding automatically. Leave both files intact for reconciliation.
        absent(&files.dir, NEXT)?;
        let (digest, bytes) = files.read(DATA)?;
        files.digest = Some(digest);
        Ok((files, bytes))
    }

    fn lock(path: &Path, parent: &File) -> io::Result<Self> {
        let dir = directory(parent, DIR.as_ref())?;
        private(&dir.metadata()?, 0o700)?;
        dir.try_lock().map_err(Error::from)?;
        Ok(Self {
            state: path.to_owned(),
            dir,
            digest: None,
        })
    }

    fn check_path(&self) -> io::Result<()> {
        let dir = directory(&state_directory(&self.state)?, DIR.as_ref())?;
        let current = dir.metadata()?;
        let pinned = self.dir.metadata()?;
        private(&current, 0o700)?;
        ensure((current.dev(), current.ino()) == (pinned.dev(), pinned.ino()))
    }

    fn read(&self, name: &str) -> io::Result<([u8; 32], Vec<u8>)> {
        let mut file = File::from(openat(
            &self.dir,
            name,
            flags() | OFlags::RDONLY,
            Mode::empty(),
        )?);
        regular(&file)?;
        let mut expected = [0u8; 32];
        file.read_exact(&mut expected)?;
        let mut bytes = Vec::new();
        (&mut file).take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        regular(&file)?;
        ensure(
            bytes.len() as u64 + 32 <= MAX_BYTES
                && expected == <[u8; 32]>::from(Sha256::digest(&bytes)),
        )?;
        Ok((expected, bytes))
    }

    pub(super) fn verify(&self) -> io::Result<()> {
        self.check_path()?;
        absent(&self.dir, NEXT)?;
        ensure(self.digest == Some(self.read(DATA)?.0))
    }

    pub(super) fn replace(&mut self, data: &[u8]) -> io::Result<()> {
        self.verify()?;
        self.publish(data)
    }

    fn new_marker(&self) -> io::Result<File> {
        Ok(openat(
            &self.dir,
            NEXT,
            flags() | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
            Mode::RUSR | Mode::WUSR,
        )?
        .into())
    }

    fn prepare(&mut self, data: &[u8]) -> io::Result<[u8; 32]> {
        ensure(data.len() as u64 + 32 <= MAX_BYTES)?;
        self.check_path()?;
        let mut file = self.new_marker()?;
        // Any error from here leaves this handle closed to further writes.
        self.digest = None;
        self.dir.sync_all()?;
        regular(&file)?;
        let digest = Sha256::digest(data);
        file.write_all(&digest)?;
        file.write_all(data)?;
        file.sync_all()?;
        self.check_path()?;
        regular(&file)?;
        Ok(digest.into())
    }

    fn finish(&mut self, digest: [u8; 32], synced: io::Result<()>) -> io::Result<()> {
        if let Err(error) = synced {
            // The rename or unlink was visible but its durability is unknown.
            // Quarantine the directory if the filesystem still allows writes.
            self.digest = None;
            if let Ok(marker) = self.new_marker() {
                let _ = marker.sync_all();
                let _ = self.dir.sync_all();
            }
            return Err(error);
        }
        self.digest = Some(digest);
        Ok(())
    }

    fn publish(&mut self, data: &[u8]) -> io::Result<()> {
        let digest = self.prepare(data)?;
        renameat(&self.dir, NEXT, &self.dir, DATA)?;
        self.finish(digest, self.dir.sync_all())
    }

    /// Keep the old, closed record under NEXT until both the new snapshot
    /// and its directory entry have reached disk. While NEXT exists, even
    /// a process crash cannot turn provisional data into a usable record.
    pub(super) fn activate(
        &mut self,
        data: &[u8],
        approved: impl FnOnce() -> bool,
    ) -> io::Result<()> {
        self.verify()?;
        let old = self.digest;
        let digest = self.prepare(data)?;
        renameat_with(&self.dir, NEXT, &self.dir, DATA, RenameFlags::EXCHANGE)?;
        self.dir.sync_all()?;
        self.check_path()?;
        ensure(self.read(DATA)?.0 == digest && Some(self.read(NEXT)?.0) == old)?;
        if !approved() {
            renameat(&self.dir, NEXT, &self.dir, DATA)?;
            self.dir.sync_all()?;
            self.digest = old;
            return Err(ErrorKind::PermissionDenied.into());
        }
        // Removing the marker is the commit point.
        unlinkat(&self.dir, NEXT, AtFlags::empty())?;
        self.finish(digest, self.dir.sync_all())
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        // Do not let a concurrent fork hold the lease until its exec.
        let _ = self.dir.unlock();
    }
}

#[test]
fn an_uncertain_final_sync_quarantines_the_writer_and_next_open() {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt};
    let dir = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let path = dir.path().canonicalize().unwrap();
    let mut files = Files::initialize(&path, b"account").unwrap();
    let error = Error::other("injected directory sync error");
    assert!(files.finish([0; 32], Err(error)).is_err());
    assert!(files.verify().is_err());
    assert!(path.join(DIR).join(NEXT).exists());
    drop(files);
    assert!(Files::open(&path).is_err());
}
