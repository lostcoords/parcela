//! Dedicated control connection under the enrolled account's live edge
//! session. Neither public HTTP nor application ingress may construct RPCs.
pub mod wire;

use parcela_browser::{Binding, Peer, Status};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Only the edge issues these handles. The actual transport monitor,
/// destination and numeric node ID never leave the edge.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Visitor {
    pub id: Uuid,
    pub node: String,
    pub user: u64,
    pub incarnation: u64,
}

impl Visitor {
    pub fn peer(&self, epoch: Uuid, tailnet: &str) -> Result<Peer, parcela_browser::Denied> {
        Peer::verified(epoch, tailnet, &self.node, self.user, self.incarnation)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Check {
    Reconcile(Vec<Status>),
    Invite { id: Uuid, claim: [u8; 32] },
    Cancel(Uuid),
    Current(Uuid),
    Stage { visitor: Uuid, binding: Binding },
    Activate { visitor: Uuid, binding: Binding },
    Verify { visitor: Uuid, binding: Binding },
    Detach(Binding),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Answer {
    Denied,
    Closed(Vec<Binding>),
    Current(Visitor),
    Confirmed(Binding),
    Done,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Request {
    Register {
        claim: [u8; 32],
    },
    Prove {
        cookie: String,
        body: String,
    },
    Login,
    Assert {
        cookie: String,
        body: String,
    },
    Manage {
        session: String,
        path: String,
        post: Option<Post>,
    },
}

/// Only a digest crosses the dashboard control channel. The one-use code
/// stays in the owner terminal and the browser's registration request.
pub fn pairing_claim(code: Uuid) -> [u8; 32] {
    Sha256::digest(code.as_bytes()).into()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Post {
    pub csrf: String,
    pub body: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Delivery {
    Browser { visitor: Visitor, request: Request },
    Disconnect(Visitor),
    Retire(Binding),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Reply {
    Denied,
    SignedOut,
    Failure,
    Done,
    Challenge { options: Value, cookie: String },
    Compare(String),
    Session(String),
    Data(Value),
}

pub type Edge = wire::Client<Check, Answer>;
pub type Agent = wire::Client<Delivery, Reply>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Welcome {
    pub session: crate::machine::edge::protocol::Session,
    pub scope: parcela_browser::Scope,
    pub bindings: Vec<Binding>,
}

pub use crate::machine::account::dashboard::private_http::serve as serve_https;
