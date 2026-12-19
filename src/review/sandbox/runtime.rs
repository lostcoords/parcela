//! Trusted host inputs. Keep the verified inodes open through Bubblewrap's
//! read-only mounts, including when packages are atomically replaced.
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const CHANGED: &str = "review runtime changed or unsafe";
const MAX_EMULATOR: u64 = 128 << 20;

/// Open this once from administrator configuration under the dedicated
/// service UID. The broker must never obtain a pin, UID or path from a PR,
/// checkout, account agent or request. The OS and the protected library
/// and firmware trees are part of the trusted host installation.
#[derive(Clone)]
pub struct Runtime {
    uid: u32,
    pub(super) lifetime: Duration,
    pub(super) executable: Arc<Pinned>,
    pub(super) libraries: Arc<Pinned>,
    pub(super) firmware: Arc<Pinned>,
}

impl Runtime {
    pub(in crate::review) fn check_service_identity(uid: u32) -> Result<()> {
        identity(uid, &fs::read_to_string("/proc/thread-self/status")?)
    }

    pub fn lifetime(&self) -> Duration {
        self.lifetime
    }

    /// `prefix` contains bin/qemu-system-x86_64, lib and share/qemu.
    /// The digest is lowercase SHA-256 from independent provisioning.
    pub fn open(uid: u32, prefix: &Path, sha256: &str, lifetime: Duration) -> Result<Self> {
        Self::check_service_identity(uid)?;
        ensure!(
            prefix.is_absolute()
                && prefix.as_os_str().len() <= 4096
                && prefix
                    .components()
                    .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
                && sha256.len() == 64
                && sha256
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                && !lifetime.is_zero()
                && lifetime <= Duration::from_secs(300),
            "invalid review runtime policy"
        );
        let executable = Pinned::open(uid, prefix.join("bin/qemu-system-x86_64"), false)?;
        let libraries = Pinned::open(uid, prefix.join("lib"), true)?;
        let firmware = Pinned::open(uid, prefix.join("share/qemu"), true)?;
        let mut hash = Sha256::new();
        let mut bytes = [0; 64 * 1024];
        let mut remaining = executable.stamp.len;
        while remaining > 0 {
            let len = bytes.len().min(remaining as usize);
            (&executable.file).read_exact(&mut bytes[..len])?;
            hash.update(&bytes[..len]);
            remaining -= len as u64;
        }
        let actual: String = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        ensure!(actual == sha256, "review emulator digest mismatch");
        let runtime = Self {
            uid,
            lifetime,
            executable: Arc::new(executable),
            libraries: Arc::new(libraries),
            firmware: Arc::new(firmware),
        };
        runtime.check()?;
        Ok(runtime)
    }

    pub(super) fn check_identity(&self, status: &str) -> Result<()> {
        identity(self.uid, status)
    }

    pub(super) fn check(&self) -> Result<()> {
        Self::check_service_identity(self.uid)?;
        for item in [&self.executable, &self.libraries, &self.firmware] {
            item.check(self.uid)?;
        }
        Ok(())
    }
}

fn identity(uid: u32, status: &str) -> Result<()> {
    // Check the real, effective, saved and filesystem UIDs. A privileged
    // helper cannot substitute a temporary effective UID for enrollment.
    let field = |name: &str| status.lines().find_map(|line| line.strip_prefix(name));
    let expected = uid.to_string();
    ensure!(
        uid != 0
            && field("Uid:")
                .is_some_and(|ids| ids.split_ascii_whitespace().eq([expected.as_str(); 4]))
            && ["CapPrm:", "CapEff:", "CapAmb:"]
                .iter()
                .all(|key| field(key).is_some_and(|caps| caps.trim() == "0000000000000000")),
        "review requires the configured unprivileged service identity"
    );
    Ok(())
}

#[derive(PartialEq)]
struct Stamp {
    device: u64,
    inode: u64,
    ctime: i64,
    nanos: i64,
    len: u64,
}

impl From<Metadata> for Stamp {
    fn from(meta: Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            ctime: meta.ctime(),
            nanos: meta.ctime_nsec(),
            len: meta.len(),
        }
    }
}

pub(super) struct Pinned {
    pub(super) file: File,
    path: PathBuf,
    stamp: Stamp,
}

impl Pinned {
    fn open(uid: u32, path: PathBuf, dir: bool) -> Result<Self> {
        protected(uid, &path)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(
                libc::O_NOFOLLOW | libc::O_NONBLOCK | if dir { libc::O_DIRECTORY } else { 0 },
            )
            .open(&path)?;
        let meta = file.metadata()?;
        ensure!(
            if dir {
                meta.is_dir()
            } else {
                meta.is_file()
                    && meta.mode() & 0o111 != 0
                    && (1..=MAX_EMULATOR).contains(&meta.len())
            },
            CHANGED
        );
        let pinned = Self {
            file,
            path,
            stamp: meta.into(),
        };
        pinned.check(uid)?;
        Ok(pinned)
    }

    pub(super) fn matches(&self, meta: Metadata) -> bool {
        self.stamp == Stamp::from(meta)
    }

    fn check(&self, uid: u32) -> Result<()> {
        protected(uid, &self.path)?;
        ensure!(
            self.matches(self.file.metadata()?) && self.matches(self.path.symlink_metadata()?),
            CHANGED
        );
        Ok(())
    }
}

fn protected(uid: u32, path: &Path) -> Result<()> {
    for entry in path.ancestors() {
        let meta = entry.symlink_metadata()?;
        ensure!(
            (meta.uid() == 0 || meta.uid() == uid)
                && (meta.mode() & 0o022 == 0
                    || (entry != path
                        && meta.is_dir()
                        && meta.uid() == 0
                        && meta.mode() & 0o1000 != 0))
                && if entry == path {
                    meta.is_dir() || (meta.is_file() && meta.mode() & 0o6000 == 0)
                } else {
                    meta.is_dir()
                },
            CHANGED
        );
    }
    Ok(())
}
