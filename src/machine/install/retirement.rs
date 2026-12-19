//! Preflight every destination before removing any proof. The journal records
//! which directory may appear on either side of each interrupted rename.
use super::{
    files::{self, Directory},
    journal::Journal,
    provision::directories,
};
use crate::{machine::policy::*, state::private::stable_identity};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, os::unix::fs::MetadataExt, path::PathBuf};

struct Move {
    source: Directory,
    destination: PathBuf,
    identity: Option<String>,
}

#[derive(serde::Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum State {
    Pending,
    Retired,
    LostOnReboot,
}

// st_dev alone misses bind mounts within the same filesystem. Renaming
// across a mount boundary or renaming a mount point would fail too late.
#[cfg(target_os = "linux")]
fn mount_id(path: &std::path::Path) -> Result<u64> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let file = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?;
    let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
    Ok(info
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))
        .context("cannot verify the retirement mount")?
        .trim()
        .parse()?)
}

impl Move {
    fn check(&self) -> Result<State> {
        let parent = self
            .destination
            .parent()
            .context("missing retirement parent")?;
        let exists = Directory::new(parent, 0, 0, 0o700).present()?;
        let mut retired = self.source.clone();
        retired.path = self.destination.clone();
        let (path, state) = if self.source.present()? {
            ensure!(
                files::inspect(&retired.path)?.is_none(),
                "retirement destination already occupied: {}",
                retired.path.display()
            );
            (&self.source.path, State::Pending)
        } else if retired.present()? {
            (&retired.path, State::Retired)
        } else {
            // Linux may discard the entire /run tree on a cold restart.
            ensure!(
                cfg!(target_os = "linux")
                    && self.source.path.starts_with(RUNTIME)
                    && self.identity.is_none(),
                "missing retirement source and destination for {}",
                self.source.path.display()
            );
            return Ok(State::LostOnReboot);
        };
        let metadata = std::fs::symlink_metadata(path)?;
        let ancestor = if exists {
            parent
        } else {
            parent.parent().context("missing retirement root")?
        };
        ensure!(
            metadata.dev() == ancestor.metadata()?.dev()
                && Some(stable_identity(&metadata)) == self.identity,
            "retirement directory changed or cannot be moved atomically: {}",
            path.display()
        );
        #[cfg(target_os = "linux")]
        {
            let mount = mount_id(path)?;
            ensure!(
                mount == mount_id(ancestor)?
                    && mount == mount_id(path.parent().context("missing source parent")?)?,
                "retirement cannot cross a mount boundary: {}",
                path.display()
            );
        }
        Ok(state)
    }

    fn apply(&self) -> Result<()> {
        if self.check()? == State::Pending {
            files::retire(&self.source.path, &self.destination)?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Plan {
    accounts: Vec<(Account, [Move; 3])>,
    services: Vec<Move>,
}

impl Plan {
    pub fn prepare(journal: &mut Journal, resume: bool) -> Result<Self> {
        let mut plan = Self::default();
        #[cfg(target_os = "linux")]
        let rebooted = resume && journal.resume_boot()?;
        let Some(old) = &journal.installed else {
            return Ok(plan);
        };
        let change = journal.pending.as_mut().context("missing change")?;
        let mut sources: BTreeMap<_, _> = directories(&old.machine)
            .into_iter()
            .map(|d| (d.path.clone(), d))
            .collect();
        let mut pin = |path: PathBuf, dest: &str, name: String| -> Result<Move> {
            let source = sources.remove(&path).context("unknown retirement path")?;
            let destination = PathBuf::from(dest).join(name);
            let identity = if resume {
                let saved = change
                    .retirements
                    .get_mut(&path)
                    .context("missing retirement identity")?;
                #[cfg(target_os = "linux")]
                if rebooted && path.starts_with(RUNTIME) {
                    // Only tmpfiles may recreate a lost runtime directory.
                    // Never adopt a persistent tree or a post-boot archive.
                    ensure!(
                        files::inspect(&destination)?.is_none(),
                        "unexpected retirement destination after reboot"
                    );
                    *saved = if source.present()? {
                        use super::platform::TMPFILES;
                        let hash = old
                            .documents
                            .get(TMPFILES)
                            .context("missing tmpfiles receipt")?;
                        ensure!(
                            files::matches(std::path::Path::new(TMPFILES), &[hash])?,
                            "unexpected runtime directory after reboot"
                        );
                        Some(stable_identity(&std::fs::symlink_metadata(&path)?))
                    } else {
                        None
                    };
                }
                saved.clone()
            } else {
                ensure!(
                    source.present()?,
                    "missing retirement source: {}",
                    path.display()
                );
                let identity = Some(stable_identity(&std::fs::symlink_metadata(&path)?));
                change.retirements.insert(path, identity.clone());
                identity
            };
            Ok(Move {
                source,
                destination,
                identity,
            })
        };
        let runtime = format!("{RUNTIME}/retired");
        for account in old.machine.accounts.iter().filter(|a| a.enabled) {
            if change.next.as_ref().is_some_and(|d| {
                d.machine
                    .accounts
                    .iter()
                    .any(|a| a.enabled && a.id == account.id)
            }) {
                continue;
            }
            let id = account.id;
            plan.accounts.push((
                account.clone(),
                [
                    pin(account.directory(), files::RETIRED, id.to_string())?,
                    pin(
                        account.approvals_root(),
                        files::RETIRED,
                        format!("approvals-{id}"),
                    )?,
                    pin(account.runtime_root(), &runtime, id.to_string())?,
                ],
            ));
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
        if let Some(name) = super::platform::review::retirement(
            &old.machine,
            change.next.as_ref().map(|d| &d.machine),
        ) {
            plan.services.push(pin(
                super::platform::review::RUNTIME.into(),
                &runtime,
                name,
            )?);
        }
        if change.next.is_none() {
            let id = old.machine.id;
            for role in ["issuer", "edge"] {
                plan.services.push(pin(
                    PathBuf::from(RUNTIME).join(role),
                    &runtime,
                    format!("{role}-{id}"),
                )?);
            }
            plan.services.push(pin(
                EDGE_STATE.into(),
                files::RETIRED,
                format!("edge-{id}"),
            )?);
        }
        plan.check()?;
        Ok(plan)
    }

    fn moves(&self) -> impl Iterator<Item = &Move> {
        self.accounts
            .iter()
            .flat_map(|(_, entries)| entries)
            .chain(&self.services)
    }

    pub fn report(&self) -> Result<Vec<serde_json::Value>> {
        self.moves()
            .map(|entry| {
                Ok(serde_json::json!({
                    "source":entry.source.path,
                    "destination":entry.destination,
                    "state":entry.check()?,
                }))
            })
            .collect()
    }

    pub fn check(&self) -> Result<()> {
        for entry in self.moves() {
            entry.check()?;
        }
        Ok(())
    }

    pub fn apply(&self) -> Result<()> {
        self.check()?;
        for (account, entries) in &self.accounts {
            files::remove(&account.proof_file())?;
            for entry in entries {
                entry.apply()?;
            }
            #[cfg(target_os = "linux")]
            super::platform::identities::Identities::load()?.release_group(account)?;
        }
        for entry in &self.services {
            entry.apply()?;
        }
        Ok(())
    }
}
