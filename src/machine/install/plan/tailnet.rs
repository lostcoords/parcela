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
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "TailnetSetting"))]
#[serde(untagged)]
pub(super) enum Setting {
    Enabled(Box<Selection>),
    Off(#[cfg_attr(test, schemars(extend("const" = false)))] bool),
}

/// Only omission retains existing grants. Do not silently accept null.
pub(super) fn setting<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Setting>, D::Error> {
    Setting::deserialize(d).map(Some)
}

#[cfg(test)]
#[expect(
    dead_code,
    reason = "Serde checks the SDK type without reading the mirror"
)]
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(remote = "Identity", deny_unknown_fields)]
struct Device {
    /// Stable ID of the enrolled tailnet.
    tailnet: String,
    /// Stable node ID of the installation device.
    node: String,
    /// Exact device hostname from the enrollment receipt, including any collision suffix.
    fqdn: String,
    /// Verified device addresses. If both are present, give IPv4 first.
    #[schemars(length(min = 1, max = 2))]
    ips: Vec<IpAddr>,
}

/// Supply at least one audience and include all grants to retain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "Tailnet"))]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    /// Installation device name assigned at enrollment.
    #[cfg_attr(test, schemars(regex(pattern = "^parcela-[a-z2-7]{16}$")))]
    name: String,
    /// Independently verified identity from the enrollment receipt. Keep enrollment keys out of YAML.
    #[cfg_attr(test, schemars(with = "Device"))]
    device: Identity,
    /// Use services for approved Tailscale Services or domains for operator-managed DNS and TLS.
    names: Naming,
    /// Dashboards and Services require true to acknowledge public Certificate Transparency logging.
    #[serde(default)]
    acknowledge_public_ct: bool,
    /// Enabled headless logins allowed to pair a dashboard on the device hostname.
    #[cfg_attr(test, schemars(extend("uniqueItems" = true)))]
    #[serde(default)]
    dashboard: Vec<String>,
    /// Enabled logins allowed to request private app sharing.
    #[cfg_attr(test, schemars(extend("uniqueItems" = true)))]
    #[serde(default)]
    apps: Vec<String>,
    /// In domains mode, assign one non-overlapping zone per app owner.
    #[serde(default)]
    zones: Vec<AssignedZone>,
    /// In services mode, list each approved endpoint and its sole authorized host.
    #[serde(default)]
    services: Vec<Approval>,
    /// Optional read-only inbox. Requires Linux x86-64 native-review, domains mode and a
    /// separate parcela-review service account. Omit from a replacement to withdraw it.
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<super::super::review::Selection>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
struct AssignedZone {
    /// Login listed in apps.
    owner: String,
    /// Private DNS suffix for this owner's app names, without a wildcard.
    #[cfg_attr(test, schemars(length(max = 238)))]
    suffix: String,
    /// Edge-owned PEM chain at `/var/lib/parcela/edge/certificates/<suffix>/chain.pem`.
    certificate: PathBuf,
    /// Path to the edge-owned private key at `/var/lib/parcela/edge/certificates/<suffix>/key.pem`.
    key: PathBuf,
    /// Canonical labels with discriminators mapped to stable short labels in this zone.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    aliases: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "ServiceApproval"))]
#[serde(deny_unknown_fields)]
struct Approval {
    /// Login listed in apps.
    owner: String,
    /// Exact opaque app hostname approved for this Service.
    fqdn: String,
    /// Verified Service VIPs. If both are present, give IPv4 first.
    #[cfg_attr(test, schemars(length(min = 1, max = 2)))]
    ips: Vec<IpAddr>,
    /// Stable node ID of the only authorized host. Must match device.node.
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
                aliases: z.aliases.clone(),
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
