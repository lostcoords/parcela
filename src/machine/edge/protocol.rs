//! A single ordered control stream per enrollment. Disk mutations have stable
//! IDs. Reconnection requires a new session and a fresh backend observation.
use super::store::{Allocation, Name, Plan};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
    Serve { data_proof: Uuid },
    Check { challenge: Uuid },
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
    Retire(Uuid),
    Pulse {
        dashboard: Option<Uuid>,
        runs: Vec<Run>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    pub run: Uuid,
    pub services: BTreeMap<String, Uuid>,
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
    },
    Done,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    pub run: Uuid,
    pub generation: u64,
    pub protocol: u32,
    pub session: Session,
    pub handle: Uuid,
}
