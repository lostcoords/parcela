//! A replacement must prove launchd activation itself. Keep the old image,
//! including its inode, until that proof is durable in the install journal.
use super::{
    super::{
        files::{self, Artifact, Directory},
        journal::Journal,
    },
    EXECUTABLE,
};
use anyhow::{Context, Result, ensure};
use std::{
    ffi::CString,
    fs::File,
    io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
};

const SAVED: &str = "/opt/parcela/bin/.rollback/parcela";

fn directory() -> Directory {
    Directory::new(Path::new(SAVED).parent().unwrap(), 0, 0, 0o700)
}

fn matches_backup(digest: &str) -> Result<bool> {
    let path = Path::new(SAVED);
    let file = files::inspect(path)?.context("missing executable backup")?;
    ensure!(
        file.mode() & 0o7777 == 0o755,
        "unexpected backup permissions"
    );
    files::artifact_at(path, digest)
}

fn exchange(live: &Path, saved: &Path) -> Result<()> {
    let a = CString::new(live.as_os_str().as_bytes())?;
    let b = CString::new(saved.as_os_str().as_bytes())?;
    // SAFETY: two borrowed paths in protected directories on the same
    // filesystem. RENAME_SWAP preserves both inodes or changes neither.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(io::Error::last_os_error()).context("atomic executable exchange failed");
    }
    for path in [live, saved] {
        File::open(path.parent().context("missing executable directory")?)?.sync_all()?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(in crate::machine::install) struct Upgrade<'a> {
    before: &'a str,
    after: &'a str,
}

impl<'a> Upgrade<'a> {
    pub fn pending(journal: &'a Journal) -> Option<Self> {
        let before = journal.installed.as_ref()?.sha256.as_str();
        let after = journal.pending.as_ref()?.next.as_ref()?.sha256.as_str();
        (before != after).then_some(Self { before, after })
    }

    pub fn preflight(journal: &'a Journal, resume: bool) -> Result<()> {
        let saved = Path::new(SAVED);
        if !directory().present()? || files::inspect(saved)?.is_none() {
            return Ok(());
        }
        let upgrade = Self::pending(journal).context("unexpected executable backup")?;
        ensure!(
            resume && (matches_backup(upgrade.before)? || matches_backup(upgrade.after)?),
            "unrecognized executable backup"
        );
        Ok(())
    }

    pub fn stage(self, artifact: &mut Artifact) -> Result<()> {
        let saved = Path::new(SAVED);
        directory().create()?;
        ensure!(
            artifact.sha256 == self.after
                && files::installed_artifact(self.before)?
                && files::inspect(saved)?.is_none(),
            "executable changed before upgrade"
        );
        artifact.install_at(saved)?;
        exchange(Path::new(EXECUTABLE), saved)
    }

    pub fn rollback(self) -> Result<()> {
        let saved = Path::new(SAVED);
        let present = directory().present()? && files::inspect(saved)?.is_some();
        if !files::installed_artifact(self.before)? {
            ensure!(
                present && files::installed_artifact(self.after)? && matches_backup(self.before)?,
                "cannot authenticate prior executable"
            );
            exchange(Path::new(EXECUTABLE), saved)?;
        }
        // Also handles interruption between staging the new file and swapping,
        // or immediately after exchanging back to the original.
        if present {
            ensure!(
                matches_backup(self.after)?,
                "cannot authenticate rejected executable"
            );
            files::remove(saved)?;
        }
        Ok(())
    }

    pub fn finish(self) -> Result<()> {
        let saved = Path::new(SAVED);
        if directory().present()? && files::inspect(saved)?.is_some() {
            ensure!(
                files::installed_artifact(self.after)? && matches_backup(self.before)?,
                "unexpected executable pair after activation"
            );
            files::remove(saved)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn exchange_preserves_the_original_inode_for_running_services() -> Result<()> {
        let root = tempfile::tempdir()?;
        let live = root.path().join("live");
        let saved = root.path().join(".rollback/parcela");
        fs::create_dir(saved.parent().unwrap())?;
        fs::write(&live, "installed")?;
        fs::write(&saved, "replacement")?;
        let issuer_image = File::open(&live)?.metadata()?.ino();
        exchange(&live, &saved)?;
        assert_eq!(fs::read(&live)?, b"replacement");
        assert_eq!(fs::metadata(&saved)?.ino(), issuer_image);
        exchange(&live, &saved)?;
        assert_eq!(fs::metadata(&live)?.ino(), issuer_image);
        assert_eq!(fs::read(&saved)?, b"replacement");
        fs::remove_file(&saved)?;
        assert!(exchange(&live, &saved).is_err());
        assert_eq!(fs::metadata(&live)?.ino(), issuer_image);
        Ok(())
    }
}
