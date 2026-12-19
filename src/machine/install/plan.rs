//! Compute the same typed change for command-line and declarative requests.
//! Omission never disables a login, changes an alias or reassigns a UID.
use super::{
    Install,
    platform::identities::{Identities, Roles},
};
use crate::machine::policy::*;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
mod tailnet;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    schema: u32,
    local: Option<Local>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lan: Option<LanSetting>,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    #[serde(
        default,
        deserialize_with = "tailnet::setting",
        skip_serializing_if = "Option::is_none"
    )]
    tailnet: Option<tailnet::Setting>,
    backend: Option<Backend>,
    #[serde(default)]
    accounts: Vec<Selection>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    allow_lan: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    headless: Option<bool>,
    login: String,
    uid: Option<u32>,
    alias: Option<String>,
    enabled: Option<bool>,
    streams: Option<usize>,
    max_runs: Option<usize>,
    max_names: Option<usize>,
    #[serde(default)]
    reenroll: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum LanSetting {
    Network(crate::ingress::lan::Network),
    Off(bool),
}

impl Request {
    pub fn from_args(opts: &Install, current: Option<&Machine>) -> Result<Self> {
        let selecting = !opts.account.is_empty() || !opts.reenroll.is_empty();
        let quotas = opts.streams.is_some() || opts.max_runs.is_some() || opts.max_names.is_some();
        if let Some(path) = &opts.policy {
            ensure!(
                !selecting
                    && !quotas
                    && opts.disable.is_empty()
                    && opts.port.is_none()
                    && opts.backend_first.is_none()
                    && opts.backend_last.is_none(),
                "use --policy on its own"
            );
            let options = serde_saphyr::options! {
                alias_limits: serde_saphyr::alias_limits! { max_total_replayed_events: 0 },
            };
            // A malformed operator document might contain a misplaced secret.
            // Parser diagnostics can include the full source line.
            let request: Self = serde_saphyr::from_str_with_options(&read_admin(path)?, options)
                .map_err(|_| anyhow::anyhow!("invalid administrator policy"))?;
            ensure!(request.schema == 1, "expected machine policy schema 1");
            return Ok(request);
        }
        ensure!(selecting || !quotas, "select an account for quota changes");
        let mut request = Self {
            schema: 1,
            local: opts.port.map(|port| Local { port }),
            ..Self::default()
        };
        if opts.backend_first.is_some() || opts.backend_last.is_some() {
            let previous = current.map(|m| m.backend).unwrap_or_default();
            request.backend = Some(Backend {
                first: opts.backend_first.unwrap_or(previous.first),
                last: opts.backend_last.unwrap_or(previous.last),
            });
        }
        for (items, reenroll) in [(&opts.account, false), (&opts.reenroll, true)] {
            for item in items {
                let (login, alias) = item
                    .split_once('=')
                    .map_or((item.as_str(), None), |(login, alias)| {
                        (login, Some(alias.to_owned()))
                    });
                request.accounts.push(Selection {
                    login: login.to_owned(),
                    alias,
                    streams: opts.streams,
                    max_runs: opts.max_runs,
                    max_names: opts.max_names,
                    reenroll,
                    ..Selection::default()
                });
            }
        }
        for login in &opts.disable {
            request.accounts.push(Selection {
                login: login.clone(),
                enabled: Some(false),
                ..Selection::default()
            });
        }
        Ok(request)
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    pub(super) fn review(&self) -> Option<&super::review::Selection> {
        self.tailnet.as_ref()?.review()
    }

    pub fn empty(&self) -> bool {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        if self.tailnet.is_some() {
            return false;
        }
        self.local.is_none()
            && self.lan.is_none()
            && self.backend.is_none()
            && self.accounts.is_empty()
    }

    pub fn apply(
        &self,
        roles: Roles,
        ids: &mut Identities,
        current: Option<&Machine>,
    ) -> Result<(Machine, BTreeMap<Uuid, String>)> {
        let mut machine = current.cloned().unwrap_or_else(|| Machine {
            schema: 1,
            id: Uuid::new_v4(),
            revision: 1,
            edge_uid: roles.edge,
            issuer_uid: roles.issuer,
            #[cfg(target_os = "macos")]
            service_ids: roles.principals,
            local: Local { port: 1443 },
            backend: Backend::default(),
            lan: None,
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            tailnet: None,
            accounts: Vec::new(),
        });
        machine.local = self.local.unwrap_or(machine.local);
        machine.backend = self.backend.unwrap_or(machine.backend);
        match &self.lan {
            Some(LanSetting::Network(network)) if machine.lan.as_ref() != Some(network) => {
                // Changing the network cannot carry over old approvals.
                for a in &mut machine.accounts {
                    a.allow_lan = false;
                }
                machine.lan = Some(network.clone());
            }
            Some(LanSetting::Network(_)) => {}
            Some(LanSetting::Off(enabled)) => {
                ensure!(
                    !enabled,
                    "lan requires an explicit interface, address and prefix"
                );
                machine.lan = None;
                for a in &mut machine.accounts {
                    a.allow_lan = false;
                }
            }
            None => {}
        }
        let mut proofs = BTreeMap::new();
        let mut selected = HashSet::new();
        for selection in &self.accounts {
            let name = &selection.login;
            validate_login(name)?;
            ensure!(
                selected.insert(name),
                "duplicate account selection for {name}"
            );
            if selection.enabled == Some(false) {
                ensure!(!selection.reenroll, "cannot disable and re-enroll {name}");
                let a = machine
                    .accounts
                    .iter_mut()
                    .find(|a| a.login == *name)
                    .with_context(|| format!("no enrollment for {name}"))?;
                ensure!(
                    selection.uid.is_none_or(|uid| uid == a.uid)
                        && selection
                            .alias
                            .as_ref()
                            .is_none_or(|alias| alias == &a.alias),
                    "account identity mismatch for {name}"
                );
                ensure!(
                    selection.allow_lan != Some(true),
                    "cannot permit sharing for a disabled account"
                );
                ensure!(
                    selection.headless != Some(true),
                    "cannot start a disabled account at boot"
                );
                a.enabled = false;
                a.headless = false;
                a.allow_lan = false;
                continue;
            }
            let user = ids.user(name)?;
            ensure!(
                selection.uid.is_none_or(|uid| uid == user.uid),
                "uid does not match {name}"
            );
            let existing = machine
                .accounts
                .iter()
                .position(|a| a.login == *name || a.uid == user.uid);
            let account = if let Some(index) = existing.filter(|_| !selection.reenroll) {
                let a = &mut machine.accounts[index];
                ensure!(
                    a.enabled && a.uid == user.uid && a.gid == user.gid && a.login == *name,
                    "account identity mismatch for {name}; disable and explicitly re-enroll"
                );
                #[cfg(target_os = "macos")]
                ensure!(
                    a.os_uuid == user.os_uuid,
                    "local account UUID changed for {name}; disable and explicitly re-enroll"
                );
                ensure!(
                    selection
                        .alias
                        .as_ref()
                        .is_none_or(|alias| alias == &a.alias),
                    "account alias is immutable for {name}"
                );
                a
            } else {
                if selection.reenroll {
                    let previous = existing.context("no previous enrollment to replace")?;
                    ensure!(
                        !machine.accounts[previous].enabled,
                        "disable the previous enrollment first"
                    );
                    machine.accounts.remove(previous);
                }
                let id = Uuid::new_v4();
                let proof = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
                machine.accounts.push(Account {
                    #[cfg(test)]
                    fixture_state: None,
                    id,
                    alias: selection.alias.clone().unwrap_or_else(|| name.clone()),
                    login: name.clone(),
                    uid: user.uid,
                    gid: user.gid,
                    enabled: true,
                    streams: 128,
                    max_runs: 64,
                    max_names: 2048,
                    #[cfg(target_os = "linux")]
                    proof_gid: ids.available_id()?,
                    #[cfg(target_os = "macos")]
                    os_uuid: user.os_uuid,
                    allow_lan: false,
                    headless: false,
                    proof_sha256: digest(proof.as_bytes()),
                });
                proofs.insert(id, proof);
                machine.accounts.last_mut().unwrap()
            };
            account.allow_lan = selection.allow_lan.unwrap_or(account.allow_lan);
            account.headless = selection.headless.unwrap_or(account.headless);
            account.streams = selection.streams.unwrap_or(account.streams);
            account.max_runs = selection.max_runs.unwrap_or(account.max_runs);
            account.max_names = selection.max_names.unwrap_or(account.max_names);
        }
        ensure!(
            !machine.accounts.is_empty(),
            "fresh installation requires --account LOGIN"
        );
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        tailnet::apply(&mut machine, self.tailnet.as_ref(), ids)?;
        if current.is_some_and(|old| old != &machine) {
            machine.revision = machine
                .revision
                .checked_add(1)
                .context("machine revision exhausted")?;
        }
        machine.validate()?;
        Ok((machine, proofs))
    }
}
