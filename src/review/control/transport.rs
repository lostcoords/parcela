//! The edge owns transport, TLS, preview admission and routing. The review
//! account owns the GitHub clients, trusted UI, budget, and guest process.
//! All connections originate at the edge. Only a confirmed browser request
//! can become a launch channel. The protocol has no dial or filesystem verb.
mod edge;
mod service;
pub(crate) use edge::GuestBackend;
pub use edge::{Gateway, Relay};
pub(super) use service::{Peer, Portal, Registry};

use crate::machine::ipc;
use anyhow::{Result, ensure};
use hyper::{
    HeaderMap,
    header::{HeaderName, HeaderValue},
};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, time::Duration};
use tokio::{net::UnixStream, time::timeout};
use uuid::Uuid;

const PROTOCOL: u16 = 1;
const SHORT: Duration = Duration::from_secs(2);
const MAX_DOCUMENT: usize = 1024 * 1024;

/// Shared administrator-provisioned enrollment. Replace revision whenever
/// the account, site, operator zones or review authorization policy changes.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub installation: Uuid,
    pub revision: Uuid,
    pub account: Uuid,
    pub control: String,
    pub edge_uid: u32,
    pub review_uid: u32,
}

#[derive(Clone)]
pub struct Endpoint {
    assignment: Assignment,
    socket: PathBuf,
}

impl Endpoint {
    pub fn new(assignment: Assignment) -> Result<Self> {
        ensure!(
            assignment.edge_uid != 0
                && assignment.review_uid != 0
                && assignment.edge_uid != assignment.review_uid
                && !assignment.installation.is_nil()
                && !assignment.account.is_nil()
                && !assignment.revision.is_nil(),
            "invalid review enrollment"
        );
        Ok(Self {
            assignment,
            socket: PathBuf::from("/run/parcela/review/control.sock"),
        })
    }

    #[cfg(feature = "native-review")]
    pub(super) fn assignment(&self) -> &Assignment {
        &self.assignment
    }

    #[cfg(test)]
    pub(super) fn fixture(control: &str, account: Uuid, socket: PathBuf) -> Self {
        let assignment = Assignment {
            installation: Uuid::new_v4(),
            revision: Uuid::new_v4(),
            account,
            control: control.to_string(),
            edge_uid: ipc::uid(),
            review_uid: ipc::uid(),
        };
        Self { assignment, socket }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    version: u16,
    assignment: Assignment,
    reviewer: Uuid,
    purpose: Purpose,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Purpose {
    Attach,
    Browser { link: Uuid },
    Stream { link: Uuid, run: Uuid },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Welcome {
    Attached(Uuid),
    Browser,
    Stream,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    post: bool,
    path: String,
    headers: Fields,
    body: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    status: u16,
    headers: Fields,
    length: usize,
    continuation: bool,
}
type Fields = Vec<(String, String)>;

fn encode(headers: &HeaderMap) -> Result<Fields> {
    headers
        .iter()
        .map(|(k, v)| Ok((k.as_str().to_owned(), v.to_str()?.to_owned())))
        .collect()
}
fn decode(fields: Fields) -> Result<HeaderMap> {
    ensure!(fields.len() <= 80, "invalid control headers");
    let mut result = HeaderMap::new();
    for (k, v) in fields {
        result.append(
            HeaderName::from_bytes(k.as_bytes())?,
            HeaderValue::from_str(&v)?,
        );
    }
    Ok(result)
}

// Both processes use the same Linux boot clock. A round trip to the edge
// can only shorten the approval window.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    checked: Duration,
    until: Duration,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Command {
    Reserve { run: Uuid, session: Uuid },
    Publish(Proof),
    Verify(Proof),
    Heartbeat,
    Withdraw,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Reply {
    Reserved(String),
    Ready(String),
    Live,
    Drained,
}

async fn write(stream: &mut UnixStream, message: &impl Serialize) -> Result<()> {
    timeout(SHORT, ipc::send(stream, message)).await?
}

async fn read<T: serde::de::DeserializeOwned>(
    stream: &mut UnixStream,
    limit: Duration,
) -> Result<T> {
    timeout(limit, ipc::read(stream)).await?
}
