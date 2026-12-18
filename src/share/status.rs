//! Diagnose a selected route independently of application health. A loaded
//! listener is not evidence of external DNS, ACLs or client connectivity.
use super::{Domain, RouteKind, Share};
use crate::state::{host::Host, registry::Endpoint};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

#[derive(Debug, Serialize, Deserialize)]
pub struct Report {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_uid: Option<u32>,
    pub transport: String,
    pub authority: String,
    pub state: String,
    pub reason: Option<String>,
    pub approval: String,
    pub reachability: String,
}

fn unavailable(
    domain: &Domain,
    state: &Path,
    listeners: &crate::process::Listeners,
) -> &'static str {
    if !Host::current().is_ok_and(|h| domain.matches_policy(&h.sharing)) {
        return "binding_changed";
    }
    if let Some(binding) = &domain.service
        && binding.certificate_tag().is_err()
    {
        return "certificate_invalid";
    }
    let address = format!("127.0.0.1:{}", domain.port);
    let listener = if domain.service.is_some() {
        format!("service-{}", domain.port)
    } else {
        "domain".into()
    };
    if crate::proxy::router::listening(state, &listener, &address) {
        "route_conflict"
    } else if listeners
        .on(domain.port)
        .is_ok_and(|listeners| !listeners.is_empty())
    {
        "port_in_use"
    } else {
        "publisher_failed"
    }
}

impl Share {
    // File checks and listener inspection are shared across endpoints.
    pub(crate) fn domain_diagnostics(
        &self,
        missing: &[Domain],
        state: &Path,
        listeners: &crate::process::Listeners,
    ) -> BTreeMap<String, &'static str> {
        let mut issues = BTreeMap::new();
        for domain in missing {
            issues.insert(domain.name.clone(), unavailable(domain, state, listeners));
        }
        for domain in &self.domains {
            if let Some(binding) = &domain.service
                && binding.certificate_tag().is_err()
            {
                // A still-valid loaded leaf can outlive a partial file rotation.
                issues.insert(domain.name.clone(), "renewal_pending");
            }
        }
        issues
    }

    pub(crate) fn reports(
        &self,
        endpoint: &Endpoint,
        active: &[(String, RouteKind)],
        leased: bool,
        state: &Path,
        issues: &BTreeMap<String, &'static str>,
    ) -> Vec<Report> {
        self.routes(endpoint)
            .into_iter()
            .map(|(url, kind)| {
                let authority = url.trim_start_matches("https://");
                let published = leased && active.iter().any(|(name, k)| name == &url && *k == kind);
                let domain = self
                    .domains
                    .iter()
                    .find(|d| d.host(&endpoint.hostname) == authority);
                let (transport, approval) = match kind {
                    RouteKind::Lan => (
                        if self.lan_relay {
                            "lan_relay"
                        } else {
                            "lan_direct"
                        },
                        "required",
                    ),
                    RouteKind::Tailscale => ("serve", "network"),
                    RouteKind::Domain | RouteKind::PairedDomain => (
                        if domain.is_some_and(|d| d.service.is_some()) {
                            "domain_tls"
                        } else {
                            "domain_http"
                        },
                        if kind == RouteKind::PairedDomain {
                            "required"
                        } else {
                            "network"
                        },
                    ),
                };
                let issue = domain.and_then(|d| issues.get(&d.name).copied());
                let reason = if published {
                    issue
                } else if kind == RouteKind::Lan {
                    Some(self.lan_failure(state, &self.lan_host(endpoint), leased))
                } else if !leased {
                    Some("lease_expired")
                } else {
                    Some(match kind {
                        RouteKind::Domain | RouteKind::PairedDomain => {
                            issue.unwrap_or("binding_changed")
                        }
                        _ => "publisher_failed",
                    })
                };
                Report {
                    // SAFETY: getuid takes no arguments and cannot fail.
                    account_uid: Some(unsafe { libc::getuid() }),
                    transport: transport.into(),
                    authority: authority.into(),
                    state: if published {
                        "published"
                    } else {
                        "unavailable"
                    }
                    .into(),
                    reason: reason.map(String::from),
                    approval: approval.into(),
                    reachability: "unverified".into(),
                }
            })
            .collect()
    }
}
