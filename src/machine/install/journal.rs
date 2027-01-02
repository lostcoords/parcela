//! The root-only journal is written before creating any identities. It
//! distinguishes a safe retry from an attempt to adopt an unrelated job,
//! service, binary or account. Only pending enrollments need plaintext.
use super::{
    Install,
    files::{self, RECEIPT},
    plan::Request,
    platform::identities::{Identities, Roles},
};
use crate::machine::{
    edge::maintenance::{Fence, Scope},
    policy::*,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deployment {
    pub machine: Machine,
    pub sha256: String,
    pub fingerprint: String,
    /// Hash the actual templates installed by *that* build. An update may
    /// change their text without adopting a different administrator's files.
    pub documents: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// launchd may spawn the listener immediately at bootstrap. Only the
    /// non-login roles, their executable and edge socket parent are prepared.
    #[cfg(target_os = "macos")]
    Staging,
    /// No account, registry or issuer changes are allowed during binding.
    Claiming,
    /// Only this phase of a fresh install may create the initial registry.
    Provisioning,
    /// Every subsequent attempt must validate the existing registry.
    Ready,
    /// The postcondition has been verified. Only marker retirement and
    /// publication of the new receipt remain, both idempotent.
    Applied,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub stage: Stage,
    pub original_units: files::Documents,
    pub request: Option<Request>,
    pub next: Option<Deployment>,
    /// Earlier builds of this same install, such as one that couldn't start.
    /// Their files may still be in place until the next attempt finishes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attempted: Vec<Deployment>,
    pub proofs: BTreeMap<Uuid, String>,
    /// Restarting after an atomic key replacement must not rotate twice.
    pub rotate_from: Option<String>,
    /// Pin every tree before any proof or service definition is removed.
    #[serde(default)]
    pub retirements: BTreeMap<PathBuf, Option<String>>,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    pub schema: u32,
    pub roles: Roles,
    pub roles_created: bool,
    pub installed: Option<Deployment>,
    pub pending: Option<Change>,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) tailnet_enrollment: Option<super::enrollment::Receipt>,
    // A deleted GID can remain in the supplementary groups of processes
    // until reboot. Do not give one of those logins a new account's proof.
    #[cfg(target_os = "linux")]
    boot: Option<Uuid>,
    #[cfg(target_os = "linux")]
    retired_groups: BTreeSet<u32>,
}

fn digests(machine: &Machine) -> Result<BTreeMap<String, String>> {
    Ok(super::provision::documents(machine)?
        .into_iter()
        .map(|(path, text)| (path, digest(text.as_bytes())))
        .collect())
}

impl Journal {
    pub fn fresh(roles: Roles) -> Self {
        Self {
            schema: 1,
            roles,
            roles_created: false,
            installed: None,
            pending: None,
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            tailnet_enrollment: None,
            #[cfg(target_os = "linux")]
            boot: None,
            #[cfg(target_os = "linux")]
            retired_groups: BTreeSet::new(),
        }
    }

    pub fn read() -> Result<Option<Self>> {
        let path = Path::new(RECEIPT);
        let Some(metadata) = files::inspect(path)? else {
            return Ok(None);
        };
        ensure!(
            metadata.mode() & 0o7777 == 0o600,
            "unsafe installation journal"
        );
        let state: Self =
            serde_json::from_str(&read_admin(path)?).context("invalid installation journal")?;
        ensure!(
            state.schema == 1 && !state.roles.owner.is_nil(),
            "unknown installation journal"
        );
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        ensure!(
            state.tailnet_enrollment.is_none() || state.installed.is_some(),
            "orphan tailnet enrollment"
        );
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        super::enrollment::validate_removal(&state)?;
        for item in state.owned() {
            item.machine.validate()?;
            #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
            super::review::check_retired_group(&item.machine, &state.retired_groups)?;
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            super::enrollment::verify(state.tailnet_enrollment.as_ref(), &item.machine)?;
            #[cfg(target_os = "macos")]
            ensure!(
                item.machine.service_ids == state.roles.principals,
                "inconsistent service identities"
            );
            ensure!(
                item.machine.edge_uid == state.roles.edge
                    && item.machine.issuer_uid == state.roles.issuer
                    && item.sha256.len() == 64
                    && (item.fingerprint.is_empty()
                        || item.fingerprint.len() == 64
                            && item
                                .fingerprint
                                .as_bytes()
                                .iter()
                                .all(u8::is_ascii_hexdigit)),
                "inconsistent installation metadata"
            );
        }
        Ok(Some(state))
    }

    pub fn owned(&self) -> impl Iterator<Item = &Deployment> {
        self.installed.iter().chain(
            self.pending
                .iter()
                .flat_map(|p| p.attempted.iter().chain(&p.next)),
        )
    }

    pub fn fence(&self) -> Result<Option<Fence>> {
        let (Some(previous), Some(pending)) = (&self.installed, &self.pending) else {
            return Ok(None);
        };
        let old = &previous.machine;
        let next = pending.next.as_ref();
        let scope = match next {
            Some(new)
                if new.machine.local == old.local
                    && new.machine.lan == old.lan
                    && new.machine.backend == old.backend
                    && new.sha256 == previous.sha256 =>
            {
                // A replacement gets a new enrollment ID. Check the retired
                // ID, including a previously disabled enrollment, for leases.
                // Switching the agent owner also requires idle workspaces.
                let affected: BTreeSet<_> = old
                    .accounts
                    .iter()
                    .filter(|account| {
                        !new.machine.accounts.iter().any(|a| {
                            a.id == account.id
                                && (!account.enabled || a.enabled && a.headless == account.headless)
                        })
                    })
                    .map(|a| a.id)
                    .collect();
                if affected.is_empty() {
                    return Ok(None);
                }
                Scope::Accounts(affected)
            }
            None => Scope::Uninstall,
            Some(_) => Scope::Machine,
        };
        let transition = digest(&serde_json::to_vec(&(
            old,
            &previous.sha256,
            // A corrected build continues the change that is already fenced.
            pending
                .attempted
                .first()
                .or(next)
                .map(|d| (&d.machine, &d.sha256)),
        ))?);
        Ok(Some(Fence {
            installation: old.id,
            transition,
            scope,
        }))
    }

    pub fn save(&self) -> Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        ensure!(
            text.len() <= 1_048_576,
            "installation journal exceeds 1 MiB"
        );
        files::write(Path::new(RECEIPT), &text, 0o600, 0)
    }

    /// A pending retirement may remove a group on this boot. Keep all
    /// reserved GIDs until a later boot without pending work. The changed
    /// boot and refreshed /run pins are saved in one locked journal write.
    #[cfg(target_os = "linux")]
    pub(super) fn resume_boot(&mut self) -> Result<bool> {
        let current = crate::process::boot_id()?.parse()?;
        let previous = self
            .boot
            .replace(current)
            .context("missing installation boot ID")?;
        Ok(previous != current)
    }

    pub fn begin(
        &mut self,
        opts: Option<&Install>,
        ids: &mut Identities,
        sha256: &str,
    ) -> Result<()> {
        let current = self.installed.as_ref().map(|i| &i.machine);
        let request = opts.map(|o| Request::from_args(o, current)).transpose()?;
        let rotate = opts.is_some_and(|o| o.rotate_intermediate);
        ensure!(
            !rotate
                || (current.is_some()
                    || self
                        .pending
                        .as_ref()
                        .is_some_and(|p| p.next.is_some() && p.stage == Stage::Ready))
                    && request.as_ref().is_some_and(Request::empty)
                    && opts.is_some_and(|o| o.policy.is_none()),
            "use --rotate-intermediate on its own after installation"
        );
        if let Some(change) = &mut self.pending {
            ensure!(
                !rotate || change.rotate_from.is_some() || change.stage != Stage::Applied,
                "commit the applied installation before rotating"
            );
            ensure!(
                request == change.request
                    || change.request.is_some() && request.as_ref().is_some_and(Request::empty),
                "finish the pending {} first",
                if change.request.is_some() {
                    "install"
                } else {
                    "uninstall"
                }
            );
            if let Some(item) = change.next.as_mut()
                && item.sha256 != sha256
            {
                ensure!(
                    matches!(change.stage, Stage::Provisioning | Stage::Ready),
                    "resume with the same staged administrator executable"
                );
                change.attempted.push(item.clone());
                item.sha256 = sha256.into();
                item.documents = digests(&item.machine)?;
            }
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        {
            let boot = crate::process::boot_id()?.parse()?;
            if self.boot != Some(boot) {
                self.retired_groups.clear();
                self.boot = Some(boot);
            }
            ids.reserve(self.retired_groups.iter().copied());
            // A group may already be absent from /etc/group while old
            // logins still hold its GID. Reserve active proofs before
            // allocating any new ones, even for a combined disable/enroll.
            if let Some(machine) = current {
                ids.reserve(
                    machine
                        .accounts
                        .iter()
                        .filter(|a| a.enabled)
                        .map(|a| a.proof_gid),
                );
            }
        }
        let rotate_from = rotate.then(files::signer_digest).transpose()?;
        let mut proofs = BTreeMap::new();
        let next = if let Some(selected) = &request {
            let (mut machine, tokens) = selected.apply(self.roles, ids, current)?;
            if rotate {
                machine.revision = machine
                    .revision
                    .checked_add(1)
                    .context("machine revision exhausted")?;
                machine.validate()?;
            }
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            super::enrollment::verify(self.tailnet_enrollment.as_ref(), &machine)?;
            proofs = tokens;
            Some(Deployment {
                documents: digests(&machine)?,
                machine,
                sha256: sha256.into(),
                fingerprint: self
                    .installed
                    .as_ref()
                    .map(|i| i.fingerprint.clone())
                    .unwrap_or_default(),
            })
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        if let Some(old) = current {
            for account in old.accounts.iter().filter(|a| a.enabled) {
                if !next.as_ref().is_some_and(|d| {
                    d.machine
                        .accounts
                        .iter()
                        .any(|a| a.enabled && a.id == account.id)
                }) {
                    self.retired_groups.insert(account.proof_gid);
                }
            }
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
        if let Some(target) = &next {
            // Supplied service IDs bypass the ordinary ID allocator.
            // Include retirements made by this same policy transition.
            super::review::check_retired_group(&target.machine, &self.retired_groups)?;
        }
        self.pending = Some(Change {
            retirements: BTreeMap::new(),
            stage: if next.is_some() {
                #[cfg(target_os = "macos")]
                if self.installed.is_none() {
                    Stage::Staging
                } else {
                    Stage::Claiming
                }
                #[cfg(target_os = "linux")]
                Stage::Claiming
            } else {
                Stage::Ready
            },
            original_units: Default::default(),
            rotate_from,
            request,
            next,
            attempted: Vec::new(),
            proofs,
        });
        Ok(())
    }
}
