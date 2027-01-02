//! Root-selected transport and audiences. The edge checks the live device,
//! publisher, certificate and browser evidence separately on each binding.
use super::{Account, EDGE_STATE, Machine};
use crate::{
    ingress::issuer::{Operator, Scope},
    project::config::dns_label,
};
use anyhow::{Context, Result, ensure};
use parcela_tsnet::{Config, Identity};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Naming {
    Services,
    Domains,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Zone {
    pub suffix: String,
    pub certificate: PathBuf,
    pub key: PathBuf,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub aliases: BTreeMap<String, String>,
}

/// The label in every zone that leads to its owner's dashboard.
const DASHBOARD: &str = "parcela";

impl Zone {
    /// An administrator's alias comes first. Otherwise use the app's own short
    /// name, unless it already means something else in this zone.
    pub(in crate::machine) fn short_name(
        &self,
        hostname: &str,
        own: Option<&str>,
    ) -> Option<String> {
        let (label, zone) = hostname.split_once('.')?;
        if zone != self.suffix {
            return None;
        }
        self.aliases
            .get(label)
            .map(String::as_str)
            .or_else(|| {
                own.filter(|name| {
                    *name != DASHBOARD && !self.aliases.values().any(|alias| alias == name)
                })
            })
            .map(|alias| format!("{alias}.{zone}"))
    }

    pub(in crate::machine) fn dashboard_name(&self) -> String {
        format!("{DASHBOARD}.{}", self.suffix)
    }

    /// Operator-provided material dedicated to this zone. The edge owns
    /// the single-link PEM files. Operator::load enforces an edge-private
    /// key (0400/0600), safe ancestry, SAN scope and independent trust.
    pub fn operator(&self, edge_uid: u32) -> Operator {
        Operator {
            scope: Scope::Children(self.suffix.clone()),
            chain: self.certificate.clone(),
            key: self.key.clone(),
            owner_uid: edge_uid,
        }
    }

    fn validate(&self) -> Result<()> {
        let zone = &self.suffix;
        ensure!(
            zone.len() <= 238
                && zone.contains('.')
                && zone.split('.').all(|label| dns_label(label).is_ok())
                && rustls::pki_types::DnsName::try_from(zone.as_str()).is_ok()
                && !zone.ends_with(".localhost")
                && !zone.ends_with(".local")
                && zone != "ts.net"
                && !zone.ends_with(".ts.net"),
            "invalid tailnet application zone"
        );
        let base = Path::new(EDGE_STATE).join("certificates").join(zone);
        ensure!(
            self.certificate.as_os_str() == base.join("chain.pem").as_os_str()
                && self.key.as_os_str() == base.join("key.pem").as_os_str(),
            "zone certificate and key must use {EDGE_STATE}/certificates/<suffix>/chain.pem and key.pem"
        );
        let mut short = BTreeSet::new();
        let reserved = |label: &str| {
            label
                .rsplit_once('-')
                .is_some_and(|(stem, tag)| !stem.is_empty() && opaque(tag, "", 10))
        };
        ensure!(
            self.aliases.iter().all(|(canonical, alias)| {
                dns_label(canonical).is_ok()
                    && dns_label(alias).is_ok()
                    && canonical.len().max(alias.len()) + 1 + zone.len() <= 253
                    && reserved(canonical)
                    && !reserved(alias)
                    && alias != DASHBOARD
                    && short.insert(alias)
            }),
            "invalid or conflicting tailnet short name"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub owner: Uuid,
    pub ips: Vec<IpAddr>,
    pub sole_host: String,
}

/// A grant belongs to one uninterrupted authorization of one enrollment.
/// Persist its ID even while the edge or embedded device is offline.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct Dashboard(BTreeMap<Uuid, Uuid>);

impl Dashboard {
    pub fn contains(&self, enrollment: &Uuid) -> bool {
        self.0.contains_key(enrollment)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(in crate::machine) fn grants(&self) -> &BTreeMap<Uuid, Uuid> {
        &self.0
    }

    pub(in crate::machine) fn assign(enrollments: BTreeSet<Uuid>, previous: Option<&Self>) -> Self {
        Self(
            enrollments
                .into_iter()
                .map(|id| {
                    let grant = previous
                        .and_then(|old| old.0.get(&id))
                        .copied()
                        .unwrap_or_else(Uuid::new_v4);
                    (id, grant)
                })
                .collect(),
        )
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Tailnet {
    pub name: String,
    pub device: Identity,
    pub names: Naming,
    pub acknowledge_public_ct: bool,
    pub dashboard: Dashboard,
    pub apps: BTreeSet<Uuid>,
    pub zones: BTreeMap<Uuid, Zone>,
    pub services: BTreeMap<String, Service>,
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<super::Review>,
}

pub(in crate::machine) fn device_directory() -> PathBuf {
    Path::new(EDGE_STATE).join("tsnet")
}

fn opaque(label: &str, prefix: &str, width: usize) -> bool {
    label.strip_prefix(prefix).is_some_and(|id| {
        id.len() == width
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
    })
}

pub(in crate::machine) fn valid_device_name(name: &str) -> bool {
    opaque(name, "parcela-", 16)
}

fn valid_ips(ips: &[IpAddr]) -> bool {
    matches!(ips, [_] | [IpAddr::V4(_), IpAddr::V6(_)])
        && ips.iter().all(|ip| match ip {
            IpAddr::V4(ip) => {
                matches!(ip.octets(), [100, 64..=127, _, _])
                    && !matches!(ip.octets(), [100, 115, 92..=93, _] | [100, 100, 100, 100])
            }
            IpAddr::V6(ip) => {
                matches!(ip.segments(), [0xfd7a, 0x115c, 0xa1e0, _, _, _, _, _])
                    && ip.segments()[3] != 0x0b1a
                    && ip.segments() != [0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0x53]
            }
        })
}

pub(in crate::machine) fn validate_device<'a>(name: &str, device: &'a Identity) -> Result<&'a str> {
    let (host, suffix) = device
        .fqdn
        .split_once('.')
        .context("missing tailnet suffix")?;
    let stable = |id: &str| {
        (1..=100).contains(&id.len())
            && !id.contains("tskey-")
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    ensure!(
        valid_device_name(name)
            && !device.fqdn.contains("tskey-")
            && host.len() <= 63
            && (host == name
                || host
                    .strip_prefix(name)
                    .and_then(|rest| rest.strip_prefix('-'))
                    .is_some_and(|collision| !collision.is_empty()
                        && collision.bytes().all(|b| b.is_ascii_digit())))
            && suffix
                .strip_suffix(".ts.net")
                .is_some_and(|label| dns_label(label).is_ok())
            && stable(&device.node)
            && stable(&device.tailnet)
            && valid_ips(&device.ips),
        "invalid pinned tailnet device"
    );
    Ok(suffix)
}

impl Tailnet {
    pub fn config(&self) -> Config {
        Config {
            directory: device_directory(),
            name: self.name.clone(),
            names: match self.names {
                Naming::Services => parcela_tsnet::Naming::Services,
                Naming::Domains => parcela_tsnet::Naming::Domains,
            },
            dashboard: !self.dashboard.is_empty(),
        }
    }

    pub(super) fn validate(&self, machine: &Machine) -> Result<()> {
        let accounts = &machine.accounts;
        let suffix = validate_device(&self.name, &self.device)?;
        ensure!(
            self.has_audience(),
            "use tailnet: false to withdraw the device"
        );
        ensure!(
            self.acknowledge_public_ct
                || self.dashboard.is_empty() && self.names == Naming::Domains,
            "acknowledge_public_ct: true required for dashboard or Tailscale Service certificates"
        );
        #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
        if let Some(review) = &self.review {
            review.validate(machine, self)?;
        }
        let enrolled = |id: &Uuid| accounts.iter().find(|a| a.enabled && a.id == *id);
        let mut grants = BTreeSet::new();
        ensure!(
            self.dashboard.grants().iter().all(|(id, grant)| {
                enrolled(id).is_some_and(|a| a.headless)
                    && !grant.is_nil()
                    && *grant != machine.id
                    && !accounts.iter().any(|a| a.id == *grant)
                    && grants.insert(*grant)
            }),
            "tailnet dashboard requires a distinct grant for each enabled headless account"
        );
        ensure!(
            self.apps.iter().all(|id| enrolled(id).is_some()),
            "tailnet apps require enabled accounts"
        );
        match self.names {
            Naming::Domains => {
                ensure!(
                    self.services.is_empty() && self.zones.keys().eq(&self.apps),
                    "domains require one dedicated zone per app owner and no Services"
                );
                for (id, zone) in &self.zones {
                    zone.validate()?;
                    let suffix = format!(".{}", zone.suffix);
                    ensure!(
                        !self.zones.iter().any(|(other, z)| other != id
                            && (z.suffix == zone.suffix || z.suffix.ends_with(&suffix))),
                        "overlapping tailnet application zones"
                    );
                }
            }
            Naming::Services => {
                ensure!(self.zones.is_empty(), "Services cannot use operator zones");
                let mut ips: BTreeSet<_> = self.device.ips.iter().copied().collect();
                for (name, service) in &self.services {
                    ensure!(
                        self.apps.contains(&service.owner)
                            && name.split_once('.').is_some_and(
                                |(label, zone)| zone == suffix && opaque(label, "app-", 10)
                            )
                            && service.sole_host == self.device.node
                            && valid_ips(&service.ips)
                            && service.ips.iter().all(|ip| ips.insert(*ip)),
                        "invalid Tailscale Service name, owner, VIP or sole host"
                    );
                }
            }
        }
        Ok(())
    }

    /// An omitted operator selection must never transfer permission to a
    /// new enrollment of the same login or UID.
    pub(in crate::machine) fn retain_enabled(&mut self, accounts: &[Account]) -> bool {
        self.dashboard.0.retain(|id, _| {
            accounts
                .iter()
                .any(|a| a.enabled && a.headless && a.id == *id)
        });
        self.apps
            .retain(|id| accounts.iter().any(|a| a.enabled && a.id == *id));
        self.zones.retain(|id, _| self.apps.contains(id));
        self.services.retain(|_, s| self.apps.contains(&s.owner));
        #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
        if self.review.as_ref().is_some_and(|site| {
            !accounts
                .iter()
                .any(|owner| owner.enabled && owner.id == site.account)
        }) {
            self.review = None;
        }
        self.has_audience()
    }

    fn has_audience(&self) -> bool {
        #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
        if self.review.is_some() {
            return true;
        }
        !self.apps.is_empty() || !self.dashboard.is_empty()
    }
}

#[test]
fn a_zone_prefers_the_administrators_alias_and_reserves_the_dashboard() {
    let zone = Zone {
        suffix: "dev.example".into(),
        certificate: Default::default(),
        key: Default::default(),
        aliases: BTreeMap::from([("shop-abcdefghij".into(), "store".into())]),
    };
    let short = |label: &str, own| zone.short_name(&format!("{label}.dev.example"), own);
    let named = |label: &str| Some(format!("{label}.dev.example"));
    assert_eq!(short("shop-abcdefghij", Some("shop")), named("store"));
    assert_eq!(short("blog-abcdefghij", Some("blog")), named("blog"));
    assert_eq!(short("blog-abcdefghij", None), None);
    for taken in ["store", "parcela"] {
        assert_eq!(short("blog-abcdefghij", Some(taken)), None);
    }
    assert_eq!(
        zone.short_name("blog-abcdefghij.other.example", Some("blog")),
        None
    );
    assert_eq!(Some(zone.dashboard_name()), named("parcela"));
}
