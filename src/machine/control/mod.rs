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
    Invite {
        id: Uuid,
        claims: PairingClaims,
    },
    Cancel(Uuid),
    Current(Uuid),
    PairingMethod(Uuid),
    Stage {
        visitor: Uuid,
        binding: Binding,
        previous: Option<Binding>,
    },
    Activate {
        visitor: Uuid,
        binding: Binding,
    },
    Verify {
        visitor: Uuid,
        binding: Binding,
    },
    Detach {
        binding: Binding,
        previous: Option<Binding>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Answer {
    Denied,
    Closed(Vec<Binding>),
    Current(Visitor),
    Confirmed(Binding),
    PairingMethod(PairingMethod),
    Done,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Request {
    Register {
        claim: PairingClaim,
    },
    Replace {
        previous: Binding,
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

/// The short code and the link have independent digests. Attempts at the
/// short code must not make the link unusable.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingClaims {
    pub link: [u8; 32],
    pub code: [u8; 32],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum PairingClaim {
    Link([u8; 32]),
    Code([u8; 32]),
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum PairingMethod {
    Link,
    Code,
}

const CODE_ALPHABET: &[u8; 20] = b"BCDFGHJKLMNPQRSTVWXZ";

pub fn new_pairing_code() -> String {
    // The first six bytes of a v4 UUID are random. Reject bytes outside a
    // multiple of the alphabet length so the letters remain uniform.
    let mut random = std::iter::repeat_with(|| Uuid::new_v4().into_bytes())
        .flat_map(|bytes| bytes.into_iter().take(6))
        .filter(|byte| *byte < 240);
    let code: String = (0..8)
        .map(|_| {
            char::from(CODE_ALPHABET[usize::from(random.next().unwrap()) % CODE_ALPHABET.len()])
        })
        .collect();
    format!("{}-{}", &code[..4], &code[4..])
}

pub fn pairing_code_claim(code: &str) -> Option<[u8; 32]> {
    if code.len() > 16 {
        return None;
    }
    let letters: [u8; 8] = code
        .bytes()
        .filter(|b| *b != b'-' && !b.is_ascii_whitespace())
        .map(|b| b.to_ascii_uppercase())
        .collect::<Vec<_>>()
        .try_into()
        .ok()?;
    letters
        .iter()
        .all(|b| CODE_ALPHABET.contains(b))
        .then(|| Sha256::digest(letters).into())
}

pub fn pairing_link_claim(token: Uuid) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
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
    LinkAccepted,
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
