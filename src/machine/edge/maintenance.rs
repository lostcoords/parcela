//! Keep an interrupted installation from racing an account's next Prepare.
//! This marker contains only public enrollment IDs and a digest of the
//! transition. It is never consulted by Close, Finish or lease withdrawal.
#[cfg(target_os = "linux")]
use super::super::policy::STATE;
use super::super::policy::read_admin;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io,
    os::unix::fs::MetadataExt,
    path::Path,
};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Scope {
    Machine,
    Accounts(BTreeSet<Uuid>),
}

impl Scope {
    fn includes(&self, id: Uuid) -> bool {
        match self {
            Self::Machine => true,
            Self::Accounts(ids) => ids.contains(&id),
        }
    }

    #[cfg(any(test, target_os = "linux"))]
    pub fn require_idle(&self, active: &BTreeSet<Uuid>) -> Result<()> {
        ensure!(
            !active.iter().any(|id| self.includes(*id)),
            "stop all affected runs with parcela down before changing the installation"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Fence {
    pub installation: Uuid,
    pub transition: String,
    pub scope: Scope,
}

impl Fence {
    #[cfg(target_os = "linux")]
    pub fn path() -> std::path::PathBuf {
        Path::new(STATE).join("prepare-fence.json")
    }

    #[cfg(target_os = "linux")]
    pub fn read() -> Result<Option<Self>> {
        Self::read_in(Path::new(STATE))
    }

    fn read_in(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join("prepare-fence.json");
        let metadata = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        ensure!(
            metadata.mode() & 0o7777 == 0o644,
            "unsafe maintenance marker"
        );
        Ok(Some(serde_json::from_str(&read_admin(&path)?)?))
    }

    fn permit(&self, installation: Uuid, account: Uuid) -> Result<()> {
        ensure!(
            self.installation == installation && !self.scope.includes(account),
            "maintenance_in_progress"
        );
        Ok(())
    }
}

pub(super) fn guard(dir: &Path, installation: Uuid, account: Uuid) -> Result<File> {
    let file = File::open(dir)?;
    file.try_lock_shared().context("maintenance_in_progress")?;
    if let Some(fence) = Fence::read_in(dir)? {
        fence.permit(installation, account)?;
    }
    Ok(file)
}

/// Acquired before the authenticated activity query. A concurrent Prepare
/// either commits first and is visible to the query, or fails the shared lock.
#[cfg(target_os = "linux")]
pub(crate) fn exclusive() -> Result<File> {
    let file = File::open(STATE)?;
    file.try_lock()
        .context("machine reservation in progress, retry the plan")?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_maintenance_blocks_only_its_targets() {
        let installation = Uuid::new_v4();
        let alice = Uuid::new_v4();
        let bob = Uuid::new_v4();
        let mut fence = Fence {
            installation,
            transition: "a".repeat(64),
            scope: Scope::Accounts(BTreeSet::from([alice])),
        };
        assert!(fence.permit(installation, alice).is_err());
        assert!(fence.permit(installation, bob).is_ok());
        assert!(fence.permit(Uuid::new_v4(), bob).is_err());
        assert!(fence.scope.require_idle(&BTreeSet::from([bob])).is_ok());
        assert!(
            fence
                .scope
                .require_idle(&BTreeSet::from([alice, bob]))
                .is_err()
        );
        fence.scope = Scope::Machine;
        assert!(fence.permit(installation, bob).is_err());
        assert!(fence.scope.require_idle(&BTreeSet::from([bob])).is_err());
    }
}
