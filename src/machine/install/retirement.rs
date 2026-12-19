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
    identity: String,
}

impl Move {
    fn check(&self) -> Result<()> {
        let parent = self
            .destination
            .parent()
            .context("missing retirement parent")?;
        let exists = Directory::new(parent, 0, 0, 0o700).present()?;
        let mut retired = self.source.clone();
        retired.path = self.destination.clone();
        let path = if self.source.present()? {
            ensure!(
                files::inspect(&retired.path)?.is_none(),
                "retirement destination already occupied: {}",
                retired.path.display()
            );
            &self.source.path
        } else if retired.present()? {
            &retired.path
        } else {
            // Linux may discard the entire /run tree on a cold restart.
            ensure!(
                cfg!(target_os = "linux") && self.source.path.starts_with(RUNTIME),
                "missing retirement source and destination for {}",
                self.source.path.display()
            );
            return Ok(());
        };
        let metadata = std::fs::symlink_metadata(path)?;
        let ancestor = if exists {
            parent
        } else {
            parent.parent().context("missing retirement root")?
        };
        ensure!(
            metadata.dev() == ancestor.metadata()?.dev()
                && stable_identity(&metadata) == self.identity,
            "retirement directory changed or cannot be moved atomically: {}",
            path.display()
        );
        Ok(())
    }

    fn apply(&self) -> Result<()> {
        self.check()?;
        files::retire(&self.source.path, &self.destination)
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
            let identity = if resume {
                change
                    .retirements
                    .get(&path)
                    .context("missing retirement identity")?
                    .clone()
            } else {
                ensure!(
                    source.present()?,
                    "missing retirement source: {}",
                    path.display()
                );
                let identity = stable_identity(&std::fs::symlink_metadata(&path)?);
                change.retirements.insert(path, identity.clone());
                identity
            };
            Ok(Move {
                source,
                destination: PathBuf::from(dest).join(name),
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

    pub fn check(&self) -> Result<()> {
        for entry in self
            .accounts
            .iter()
            .flat_map(|(_, entries)| entries)
            .chain(&self.services)
        {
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
