//! Account-side ceremonies for the gated private dashboard.
//!
//! A trusted caller supplies the installation, account and authenticated
//! transport evidence. No browser field can select an account or a device.
//! Serialize access to one Account per enrollment. Only public credential
//! records and protected dispatch metadata may be persisted.
//! The HTTP boundary owns same-origin admission, cookies and stream shutdown.
//! This crate is independent of both shipped binaries.
#![forbid(unsafe_code)]

mod channel;
mod login;
mod pairing;
mod storage;
#[cfg(test)]
mod tests;

pub use channel::{Channel, CommitGuard};
pub use login::Session;
use pairing::Pairing;
pub use pairing::{Review, Window};
use rustix::time::{ClockId, clock_gettime};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Arc, time::Duration};
pub use storage::{Account, Binding, Event, Status, Store, Suspension};
use uuid::Uuid;
use webauthn_rs::prelude::{Passkey, Url, Webauthn, WebauthnBuilder};

pub const COOKIE: &str = "__Host-parcela-ceremony";
const CHALLENGE: Duration = Duration::from_secs(120);
const LIMIT: usize = 32;
const BODY: usize = 64 * 1024;

/// One outward-facing error. A public page must not reveal account inventory,
/// the reason a credential failed verification or details of the response.
#[derive(Debug, PartialEq, Eq)]
pub struct Denied;

impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Device verification unavailable or expired")
    }
}
impl std::error::Error for Denied {}

type Result<T> = std::result::Result<T, Denied>;

fn require(ok: bool) -> Result<()> {
    ok.then_some(()).ok_or(Denied)
}

// An expired challenge cannot gain extra time from suspend or a wall clock change.
fn now() -> Duration {
    #[cfg(target_os = "linux")]
    let clock = ClockId::Boottime;
    #[cfg(not(target_os = "linux"))]
    let clock = ClockId::Monotonic;
    let t = clock_gettime(clock);
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

fn identifier(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn device_name(name: &str) -> bool {
    name.ends_with(".ts.net")
        && name.split('.').count() == 4
        && name.split('.').all(|s| {
            (1..=63).contains(&s.len())
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// Immutable authority taken from the trusted machine policy. The hostname is
/// the device's actual verified MagicDNS name, including any collision suffix.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    installation: Uuid,
    enrollment: Uuid,
    tailnet: String,
    fqdn: String,
}

impl Scope {
    pub fn new(installation: Uuid, enrollment: Uuid, tailnet: &str, fqdn: &str) -> Result<Self> {
        let scope = Self {
            installation,
            enrollment,
            tailnet: tailnet.into(),
            fqdn: fqdn.into(),
        };
        scope.check()?;
        Ok(scope)
    }

    fn check(&self) -> Result<()> {
        require(
            device_name(&self.fqdn)
                && identifier(&self.tailnet)
                && !self.installation.is_nil()
                && !self.enrollment.is_nil(),
        )
    }

    pub fn installation(&self) -> Uuid {
        self.installation
    }

    pub fn tailnet(&self) -> &str {
        &self.tailnet
    }

    pub fn enrollment(&self) -> Uuid {
        self.enrollment
    }

    pub fn fqdn(&self) -> &str {
        &self.fqdn
    }
}

/// Transport evidence, obtained after checking the private destination, SNI,
/// authority and permitted untagged, unshared user-owned peer. No Deserialize.
#[derive(Clone, PartialEq, Eq)]
pub struct Peer {
    epoch: Uuid,
    tailnet: String,
    node: String,
    user: u64,
    incarnation: u64,
}

impl Peer {
    pub fn verified(
        epoch: Uuid,
        tailnet: &str,
        node: &str,
        user: u64,
        incarnation: u64,
    ) -> Result<Self> {
        require(
            !epoch.is_nil()
                && identifier(tailnet)
                && identifier(node)
                && user != 0
                && incarnation != 0,
        )?;
        Ok(Self {
            epoch,
            tailnet: tailnet.into(),
            node: node.into(),
            user,
            incarnation,
        })
    }
    pub fn node(&self) -> &str {
        &self.node
    }
    pub fn user(&self) -> u64 {
        self.user
    }
    pub fn tailnet(&self) -> &str {
        &self.tailnet
    }
    pub fn epoch(&self) -> Uuid {
        self.epoch
    }
    pub fn incarnation(&self) -> u64 {
        self.incarnation
    }
}

/// Stable public credential data. The node and user survive an ordinary agent
/// restart. A peer incarnation, login and outstanding ceremony never do.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    scope: Scope,
    node: String,
    user: u64,
    handle: Uuid,
    passkey: Passkey,
}

impl Record {
    fn check<'a>(&self, scope: &Scope, mut existing: impl Iterator<Item = &'a Self>) -> Result<()> {
        require(
            self.scope == *scope
                && identifier(&self.node)
                && self.user != 0
                && !self.handle.is_nil()
                && !self.passkey.cred_id().is_empty()
                && !existing.any(|old| {
                    old.node == self.node
                        || old.handle == self.handle
                        || old.passkey == self.passkey
                }),
        )
    }

    /// For the machine's cross-enrollment uniqueness constraint. The public
    /// credential and its signature counter stay private to the account.
    fn credential_digest(&self) -> [u8; 32] {
        Sha256::digest(self.passkey.cred_id()).into()
    }
}

/// Send only options in JSON. Set a new host-only, single-purpose cookie on
/// each challenge. Pass exactly one cookie value to the matching finish call.
pub struct Challenge<T> {
    pub options: T,
    pub set_cookie: String,
}

struct Browser {
    digest: [u8; 32],
    peer: Peer,
    expires: Duration,
}

impl Browser {
    fn issue<T>(peer: &Peer, options: T) -> (Self, Challenge<T>) {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        (
            Self {
                digest: Sha256::digest(token.as_bytes()).into(),
                peer: peer.clone(),
                expires: now() + CHALLENGE,
            },
            Challenge {
                options,
                set_cookie: format!(
                    "{COOKIE}={token}; Max-Age={}; Secure; HttpOnly; SameSite=Strict; Path=/",
                    CHALLENGE.as_secs()
                ),
            },
        )
    }

    fn accepts(&self, peer: &Peer, token: &[u8]) -> bool {
        peer == &self.peer
            && token.len() == 64
            && self.digest == <[u8; 32]>::from(Sha256::digest(token))
            && now() < self.expires
    }
}

struct Device {
    record: Record,
    challenge: Option<login::Assertion>,
    active: Option<Arc<Peer>>,
}

pub struct Agent {
    edge: channel::Edge,
    scope: Scope,
    origin: String,
    verifier: Webauthn,
    pairing: Option<Pairing>,
    devices: HashMap<String, Device>,
    attempts: Vec<(String, Duration)>,
}

impl Agent {
    /// Supply only records verified against the machine's protected bindings.
    /// Unknown or conflicting records fail the whole restore.
    fn new(scope: Scope, records: impl IntoIterator<Item = Record>) -> Result<Self> {
        scope.check()?;
        let origin = format!("https://{}", scope.fqdn);
        let url = Url::parse(&origin).map_err(|_| Denied)?;
        let verifier = WebauthnBuilder::new(&scope.fqdn, &url)
            .map_err(|_| Denied)?
            .rp_name("Parcela")
            .allow_any_port(false)
            .allow_subdomains(false)
            .timeout(CHALLENGE)
            .build()
            .map_err(|_| Denied)?;
        let mut agent = Self {
            edge: channel::Edge::default(),
            scope,
            origin,
            verifier,
            pairing: None,
            devices: HashMap::new(),
            attempts: Vec::new(),
        };
        for record in records {
            agent.check_new(&record)?;
            agent.install(record);
        }
        Ok(agent)
    }

    fn check_new(&self, record: &Record) -> Result<()> {
        require(self.devices.len() < LIMIT)?;
        record.check(
            &self.scope,
            self.devices.values().map(|device| &device.record),
        )
    }

    fn install(&mut self, record: Record) {
        self.devices.insert(
            record.node.clone(),
            Device {
                record,
                challenge: None,
                active: None,
            },
        );
    }

    fn attempt(&mut self, peer: &Peer) -> Result<()> {
        require(self.connected(peer))?;
        let t = now();
        self.attempts.retain(|(_, until)| t < *until);
        require(
            self.attempts.len() < 64
                && self
                    .attempts
                    .iter()
                    .filter(|(node, _)| node == &peer.node)
                    .count()
                    < 6,
        )?;
        self.attempts
            .push((peer.node.clone(), t + Duration::from_secs(60)));
        Ok(())
    }

    /// Invalidate in-flight work and active sessions for a transport loss.
    /// On identity loss revoke the durable binding as well.
    pub fn disconnect(&mut self, peer: &Peer) {
        if self.scope.tailnet != peer.tailnet {
            return;
        }
        if self.pairing.as_ref().is_some_and(|p| p.matches(peer)) {
            self.pairing = None;
        }
        if let Some(device) = self.devices.get_mut(&peer.node) {
            // A delayed disconnect must leave a newer incarnation alone.
            device.challenge.take_if(|a| &a.browser.peer == peer);
            device.active.take_if(|current| current.as_ref() == peer);
        }
    }

    /// Close admission before returning the record for durable removal. The
    /// integration must keep the binding closed until both stores confirm.
    fn revoke(&mut self, node: &str, expected_digest: [u8; 32]) -> Option<Record> {
        if self.devices.get(node)?.record.credential_digest() != expected_digest {
            return None;
        }
        self.devices.remove(node).map(|device| device.record)
    }
}

fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    require(body.len() <= BODY)?;
    serde_json::from_slice(body).map_err(|_| Denied)
}

// Require the literal top-level HTTPS origin in addition to the library's
// WebAuthn checks. Never accept an embedded or related-origin ceremony.
fn exact_client(body: &[u8], expected: &str) -> Result<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Client<'a> {
        origin: &'a str,
        #[serde(default)]
        cross_origin: bool,
        top_origin: Option<&'a str>,
    }
    let c: Client<'_> = serde_json::from_slice(body).map_err(|_| Denied)?;
    require(c.origin == expected && !c.cross_origin && c.top_origin.is_none())
}
