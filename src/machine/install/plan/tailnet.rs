//! Resolve administrator-selected logins once, after any account changes.
//! Only immutable enrollment IDs enter the edge's policy.
use crate::machine::policy::{Dashboard, Machine, Naming, Service, Tailnet, Zone};
use anyhow::{Context, Result, ensure};
use parcela_tsnet::Identity;
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    path::PathBuf,
};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Setting {
    Enabled(Box<Selection>),
    Off(bool),
}

/// Only omission retains existing grants. Do not silently accept null.
pub(super) fn setting<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Setting>, D::Error> {
    Setting::deserialize(d).map(Some)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    name: String,
    device: Identity,
    names: Naming,
    #[serde(default)]
    acknowledge_public_ct: bool,
    #[serde(default)]
    dashboard: Vec<String>,
    #[serde(default)]
    apps: Vec<String>,
    #[serde(default)]
    zones: Vec<AssignedZone>,
    #[serde(default)]
    services: Vec<Approval>,
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<super::super::review::Selection>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AssignedZone {
    owner: String,
    suffix: String,
    certificate: PathBuf,
    key: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    owner: String,
    fqdn: String,
    ips: Vec<IpAddr>,
    sole_host: String,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
impl Setting {
    pub(super) fn review(&self) -> Option<&super::super::review::Selection> {
        match self {
            Self::Enabled(plan) => plan.review.as_ref(),
            Self::Off(_) => None,
        }
    }
}

impl Selection {
    fn resolve(&self, machine: &Machine, _ids: &super::Identities) -> Result<Tailnet> {
        let accounts = &machine.accounts;
        // This is the current installation's own previous committed policy.
        // Account changes already ran. Match by enrollment and exact device,
        // never by login, UID, DNS name alone or the machine revision.
        let continuing = machine
            .tailnet
            .as_ref()
            .filter(|old| old.name == self.name && old.device == self.device)
            .map(|old| &old.dashboard);
        let owner = |login: &str| {
            accounts
                .iter()
                .find(|a| a.enabled && a.login == login)
                .map(|a| a.id)
                .context("tailnet permission requires an enabled login")
        };
        let grants = |logins: &[String]| -> Result<BTreeSet<Uuid>> {
            let mut ids = BTreeSet::new();
            for login in logins {
                ensure!(ids.insert(owner(login)?), "duplicate tailnet permission");
            }
            Ok(ids)
        };
        let mut zones = BTreeMap::new();
        for z in &self.zones {
            let zone = Zone {
                suffix: z.suffix.clone(),
                certificate: z.certificate.clone(),
                key: z.key.clone(),
            };
            ensure!(
                zones.insert(owner(&z.owner)?, zone).is_none(),
                "duplicate zone owner"
            );
        }
        let mut services = BTreeMap::new();
        for s in &self.services {
            let service = Service {
                owner: owner(&s.owner)?,
                ips: s.ips.clone(),
                sole_host: s.sole_host.clone(),
            };
            ensure!(
                services.insert(s.fqdn.clone(), service).is_none(),
                "duplicate Tailscale Service"
            );
        }
        Ok(Tailnet {
            name: self.name.clone(),
            device: self.device.clone(),
            names: self.names,
            acknowledge_public_ct: self.acknowledge_public_ct,
            dashboard: Dashboard::assign(grants(&self.dashboard)?, continuing),
            apps: grants(&self.apps)?,
            zones,
            services,
            #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
            review: self
                .review
                .as_ref()
                .map(|review| {
                    review.resolve(
                        machine,
                        owner(&review.owner)?,
                        _ids.review_uid()?,
                        continuing.is_some(),
                    )
                })
                .transpose()?,
        })
    }
}

pub(super) fn apply(
    machine: &mut Machine,
    selection: Option<&Setting>,
    ids: &super::Identities,
) -> Result<()> {
    match selection {
        Some(Setting::Enabled(request)) => machine.tailnet = Some(request.resolve(machine, ids)?),
        Some(Setting::Off(value)) => {
            ensure!(
                !value,
                "tailnet requires explicit device enrollment, identity and permissions"
            );
            machine.tailnet = None;
        }
        None => {
            if let Some(policy) = &mut machine.tailnet
                && !policy.retain_enabled(&machine.accounts)
            {
                machine.tailnet = None;
            }
        }
    }
    Ok(())
}
