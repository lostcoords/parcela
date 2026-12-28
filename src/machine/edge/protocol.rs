//! A single ordered control stream per enrollment. Disk mutations have stable
//! IDs. Reconnection requires a new session and a fresh backend observation.
use super::store::{Allocation, Name, Plan, Retirement};
use crate::ingress::grant::Visitor;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub protocol: u32,
    pub installation: Uuid,
    pub account: Uuid,
    pub proof: String,
    pub purpose: Purpose,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Purpose {
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    Control {
        session: Session,
        data_proof: Uuid,
    },
    Serve {
        data_proof: Uuid,
    },
    Check {
        challenge: Uuid,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Health {
    pub challenge: Uuid,
    pub protocol: u32,
    pub version: String,
    pub revision: u64,
    pub issuer: Option<Issuer>,
    pub usage: Option<Usage>,
    // Only the caller's dashboard reservation can be probed. Neither the
    // binding nor its name belongs in the diagnostic output.
    pub dashboard: Option<Name>,
    pub certificate: Option<crate::ingress::issuer::Status>,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    pub remote: Option<Remote>,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    pub withdrawals: BTreeMap<String, String>,
}

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Remote {
    pub online: bool,
    pub agent: bool,
    pub certificate: Option<crate::ingress::issuer::Status>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Issuer {
    pub version: String,
    pub valid_from: i64,
    pub expires_at: i64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Usage {
    pub runs: usize,
    pub names: usize,
    pub streams: usize,
    pub control_streams: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub epoch: Uuid,
    pub id: Uuid,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Welcome {
    pub dashboard: Name,
    pub protocol: u32,
    pub session: Session,
    pub revision: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub session: Session,
    pub revision: u64,
    pub sequence: u64,
    pub operation: Uuid,
    pub observed: u64,
    pub action: Action,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Action {
    Prepare(Plan),
    Close(Uuid),
    Finish(Uuid),
    Reservations,
    Retirement(Uuid),
    Retire {
        workspace: Uuid,
        digest: String,
    },
    Sharing(Sharing),
    Pulse {
        dashboard: Option<Uuid>,
        runs: Vec<Run>,
    },
}

/// Only exact live handles can be shared. A visitor decision always
/// identifies both the sharing session and the individual request.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Sharing {
    Begin {
        audience: Audience,
        run: Uuid,
        binding: Uuid,
        handle: Uuid,
        policy: u64,
    },
    End {
        run: Uuid,
        id: Option<Uuid>,
    },
    Visitors {
        run: Uuid,
        id: Uuid,
    },
    Decide {
        run: Uuid,
        id: Uuid,
        visitor: Uuid,
        decision: Decision,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Audience {
    Lan,
    Tailnet,
}

impl Audience {
    pub(crate) const LAN_DURATION: std::time::Duration = std::time::Duration::from_secs(3600);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Approve,
    Deny,
    Revoke,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shared {
    pub id: Uuid,
    pub run: Uuid,
    pub generation: u64,
    pub service: String,
    pub audience: Audience,
    pub url: String,
    pub state: String,
    pub expires_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_url: Option<String>,
    /// Only the owning enrollment receives operator certificate health.
    /// The grant stays published while its existing chain remains valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<crate::ingress::issuer::Status>,
}

impl Shared {
    // A failed or verifying publication can still have a live advertisement.
    // Never infer consent to replace its audience from an SDK status.
    pub fn check_audience(&self, requested: Audience) -> anyhow::Result<()> {
        anyhow::ensure!(self.audience == requested, "unshare_required");
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub run: Uuid,
    pub bindings: BTreeMap<Uuid, Uuid>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub operation: Uuid,
    pub revision: u64,
    pub result: Result<Applied, String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum Applied {
    Allocation(Allocation),
    Pulse {
        dashboard: Option<Name>,
        states: BTreeMap<Uuid, String>,
        shares: Vec<Shared>,
        draining: BTreeSet<Uuid>,
    },
    Reservations(BTreeMap<Uuid, Vec<String>>),
    Retirement(Retirement),
    Shared(Shared),
    Visitors {
        share: Shared,
        visitors: Vec<Visitor>,
    },
    Done,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub local: Option<crate::ingress::LocalRequest>,
    pub run: Uuid,
    pub generation: u64,
    pub protocol: u32,
    pub session: Session,
    pub handle: Uuid,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{
        ipc,
        policy::{MAX_NAMES, MAX_RUNS},
    };

    #[test]
    fn an_unfinished_audience_must_be_withdrawn_before_switching() {
        for (audience, other) in [
            (Audience::Lan, Audience::Tailnet),
            (Audience::Tailnet, Audience::Lan),
        ] {
            for state in [
                "verifying",
                "announcing",
                "published",
                "drain_pending",
                "ended",
            ] {
                let grant = Shared {
                    id: Uuid::new_v4(),
                    run: Uuid::new_v4(),
                    generation: 1,
                    service: "web".into(),
                    audience,
                    url: "https://app.example".into(),
                    state: state.into(),
                    expires_at: Some(70),
                    short_url: None,
                    certificate: None,
                };
                assert!(grant.check_audience(audience).is_ok());
                assert_eq!(
                    grant.check_audience(other).unwrap_err().to_string(),
                    "unshare_required"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_full_account_of_separate_workspaces_fits_in_one_inventory_frame()
    -> anyhow::Result<()> {
        let hostname = format!("{}.localhost", "a".repeat(63));
        let names = (0..MAX_NAMES)
            .map(|_| (Uuid::new_v4(), vec![hostname.clone()]))
            .collect();
        let response = Response {
            operation: Uuid::new_v4(),
            revision: u64::MAX,
            result: Ok(Applied::Reservations(names)),
        };
        ipc::send(&mut tokio::io::sink(), &response).await
    }

    #[tokio::test]
    async fn a_full_retirement_review_fits_in_one_frame() -> anyhow::Result<()> {
        let response = Response {
            operation: Uuid::new_v4(),
            revision: u64::MAX,
            result: Ok(Applied::Retirement(Retirement {
                local_urls: vec![format!("https://{}.localhost:65535", "a".repeat(63)); MAX_NAMES],
                service_definitions: vec!["svc:app-abcdefghij".into(); MAX_NAMES],
                retired: false,
                digest: "a".repeat(64),
            })),
        };
        ipc::send(&mut tokio::io::sink(), &response).await
    }

    #[tokio::test]
    async fn a_full_account_can_renew_every_route_in_one_frame() -> anyhow::Result<()> {
        let mut routes = (0..MAX_NAMES).map(|_| (Uuid::new_v4(), Uuid::new_v4()));
        let mut states = BTreeMap::new();
        let runs = (0..MAX_RUNS)
            .map(|i| {
                let bindings: BTreeMap<_, _> =
                    routes.by_ref().take((MAX_NAMES + i) / MAX_RUNS).collect();
                states.extend(
                    bindings
                        .values()
                        .map(|id| (*id, "certificate_unavailable".to_owned())),
                );
                Run {
                    run: Uuid::new_v4(),
                    bindings,
                }
            })
            .collect();
        assert_eq!(states.len(), MAX_NAMES);
        let dashboard = Uuid::new_v4();
        states.insert(dashboard, "published".to_owned());
        let request = Request {
            session: Session {
                epoch: Uuid::new_v4(),
                id: Uuid::new_v4(),
            },
            revision: u64::MAX,
            sequence: u64::MAX,
            operation: Uuid::new_v4(),
            observed: u64::MAX,
            action: Action::Pulse {
                dashboard: Some(dashboard),
                runs,
            },
        };
        let response = Response {
            operation: request.operation,
            revision: u64::MAX,
            result: Ok(Applied::Pulse {
                dashboard: Some(Name {
                    binding: Uuid::new_v4(),
                    hostname: "a".repeat(253),
                }),
                states,
                shares: vec![],
                draining: (0..MAX_RUNS).map(|_| Uuid::new_v4()).collect(),
            }),
        };
        ipc::send(&mut tokio::io::sink(), &request).await?;
        ipc::send(&mut tokio::io::sink(), &response).await
    }
}
