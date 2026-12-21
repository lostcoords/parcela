//! One optional, operator-enrolled userspace device for the native edge.
//!
//! This crate is linked only for private access. Its calls may block and
//! belong on dedicated workers. Only the machine edge should call them.
//! Every incoming stream is encrypted. Terminate TLS in Rust, match the
//! listener, SNI and authority on **every** request, and independently check
//! owner enrollment, peer policy and browser admission. A peer alone is never
//! an application or dashboard grant.

use serde::{Deserialize, Serialize};
use std::{
    fmt,
    net::{IpAddr, SocketAddr},
    num::NonZeroU64,
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::PathBuf,
};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Naming {
    Domains,
    Services,
}

#[derive(Clone, Debug, Serialize)]
pub struct Config {
    /// Dedicated, empty 0700 directory, protected and owned by the edge.
    pub directory: PathBuf,
    /// Installer-generated parcela- followed by 16 random lowercase Base32 characters.
    pub name: String,
    pub names: Naming,
    pub dashboard: bool,
}

/// Persist in protected machine state. Reopening requires an exact match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub tailnet: String,
    pub node: String,
    pub fqdn: String,
    pub ips: Vec<IpAddr>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Service {
    pub fqdn: String,
    /// Exact administrator-verified addresses, IPv4 then IPv6 when both are present.
    pub ips: Vec<IpAddr>,
    /// Stable node ID independently confirmed as the only authorized host.
    pub sole_host: String,
}

/// Valid within this device process only. Never persist or restore a grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Publication(NonZeroU64);

impl Publication {
    pub fn id(self) -> NonZeroU64 {
        self.0
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Peer {
    pub node: String,
    pub user: u64,
    /// Valid only while the embedded client continuously verifies this peer.
    pub incarnation: NonZeroU64,
}

/// A coordinator may persist this under the pinned device, tailnet and
/// enrollment. Never accept it from a browser, project or unverified caller.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub id: NonZeroU64,
    pub node: String,
    pub user: NonZeroU64,
}

/// Dashboard authority has its own process-local incarnation. A browser may
/// use parallel TCP connections and switch address families within it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Authority {
    pub binding: Binding,
    pub incarnation: NonZeroU64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LossReason {
    /// Invalidate pending ceremonies and sessions. Require fresh sign-in.
    TransportLost,
    /// Invalidate the durable binding and credential. Require new pairing.
    IdentityLost,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Loss {
    ticket: NonZeroU64,
    pub authority: Authority,
    pub reason: LossReason,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Destination {
    /// Only operator-configured domain routes and the exact dashboard name.
    Node,
    /// Exact FQDN only. No device or wildcard fallback.
    Service {
        publication: Publication,
        fqdn: String,
    },
}

pub struct Incoming {
    pub tls: UnixStream,
    pub peer: Peer,
    /// Present only on an enabled device listener. The operator must still
    /// check the dashboard destination, TLS name, HTTP authority and policy.
    pub control: Option<Authority>,
    /// Reserved capacity. Mark the ingress peer control-only, then reject
    /// any TLS name other than the exact dashboard name.
    pub control_only: bool,
    pub source: SocketAddr,
    pub destination: SocketAddr,
    pub listener: Destination,
}

pub struct Certificate {
    pub chain: String,
    pub key: Zeroizing<String>,
}

#[derive(Debug)]
pub struct Error(String);

impl Error {
    pub fn code(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

fn protocol_error() -> Error {
    Error("transport_protocol_error".into())
}

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request<'a> {
    Record {
        config: &'a Config,
    },
    Enroll {
        config: &'a Config,
        key: &'a str,
    },
    Open {
        config: &'a Config,
        expected: &'a Identity,
    },
    Publish {
        device: u64,
        service: &'a Service,
    },
    Withdraw {
        device: u64,
        publication: Publication,
    },
    Certificate {
        device: u64,
        publication: Option<Publication>,
    },
    Status {
        device: u64,
        publication: Option<Publication>,
    },
    Accept {
        device: u64,
    },
    ReviewPeer {
        device: u64,
        peer: &'a Peer,
    },
    Recheck {
        device: u64,
        authority: &'a Authority,
    },
    RestoreControl {
        device: u64,
        binding: &'a Binding,
    },
    ForgetControl {
        device: u64,
        binding: &'a Binding,
    },
    Loss {
        device: u64,
    },
    Acknowledge {
        device: u64,
        ticket: NonZeroU64,
    },
    Close {
        device: u64,
    },
    Logout {
        device: u64,
    },
}

#[derive(Deserialize)]
struct Response {
    error: Option<String>,
    device: Option<NonZeroU64>,
    identity: Option<Identity>,
    publication: Option<Publication>,
    service: Option<Service>,
    stream: Option<Metadata>,
    loss: Option<Loss>,
    certificate: Option<KeyPair>,
}

#[derive(Deserialize)]
struct KeyPair {
    chain: String,
    key: String,
}

#[derive(Deserialize)]
struct Metadata {
    peer: Peer,
    control: Option<Authority>,
    #[serde(default)]
    control_only: bool,
    source: SocketAddr,
    destination: SocketAddr,
    service: u64,
    fqdn: String,
}

unsafe extern "C" {
    fn ParcelaTsnetRequest(ptr: *mut u8, size: i32, capacity: i32, fd: i32) -> i32;
}

fn call(request: Request<'_>, socket: Option<&UnixStream>) -> Result<Response> {
    const CAPACITY: usize = 65536;
    let mut buf = Zeroizing::new(vec![0_u8; CAPACITY]);
    let mut head = &mut buf[..16384];
    serde_json::to_writer(&mut head, &request).map_err(|_| protocol_error())?;
    let size = 16384 - head.len();
    let fd = socket.map_or(-1, AsRawFd::as_raw_fd);
    // SAFETY: buf has exactly CAPACITY writable bytes and remains exclusively
    // borrowed until Go returns. No pointer is retained. A successful accept
    // duplicates the borrowed socket before starting asynchronous work.
    let written =
        unsafe { ParcelaTsnetRequest(buf.as_mut_ptr(), size as i32, CAPACITY as i32, fd) };
    let reply = buf.get(..written as usize).ok_or_else(protocol_error)?;
    let response: Response = serde_json::from_slice(reply).map_err(|_| protocol_error())?;
    if let Some(code) = response.error {
        return Err(Error(code));
    }
    Ok(response)
}

pub struct Device {
    generation: NonZeroU64,
    closed: bool,
}

impl Device {
    /// The race-test executable retains ownership of the Go client.
    #[cfg(feature = "synthetic-edge")]
    pub fn fixture(generation: NonZeroU64) -> std::mem::ManuallyDrop<Self> {
        std::mem::ManuallyDrop::new(Self {
            generation,
            closed: false,
        })
    }

    /// Inspect a saved enrollment after an interrupted install. This is an
    /// offline record only. Verify it independently before authorizing open().
    pub fn recorded_identity(config: &Config) -> Result<Identity> {
        call(Request::Record { config }, None)?
            .identity
            .ok_or_else(protocol_error)
    }

    /// Operator action only. Use a one-use device auth key. This leaves no
    /// listener open. Persist and verify the returned identity before open().
    pub fn enroll(config: &Config, key: &str) -> Result<Identity> {
        call(Request::Enroll { config, key }, None)?
            .identity
            .ok_or_else(protocol_error)
    }

    /// Reopen the pinned identity under the exclusive directory lock.
    /// Recovery clears persisted advertisements before connecting and
    /// verifies the live SDK has no handlers or Services before admission.
    /// Failure never triggers enrollment.
    pub fn open(config: &Config, expected: &Identity) -> Result<Self> {
        call(Request::Open { config, expected }, None)?
            .device
            .map(|generation| Self {
                generation,
                closed: false,
            })
            .ok_or_else(protocol_error)
    }

    pub fn status(&self, publication: Option<Publication>) -> Result<Identity> {
        call(
            Request::Status {
                device: self.generation.get(),
                publication,
            },
            None,
        )?
        .identity
        .ok_or_else(protocol_error)
    }

    /// Requires an explicit share and operator confirmation of this assignment.
    /// The edge must validate TLS and the actual application separately.
    pub fn publish(&self, service: &Service) -> Result<Publication> {
        call(
            Request::Publish {
                device: self.generation.get(),
                service,
            },
            None,
        )?
        .publication
        .ok_or_else(protocol_error)
    }

    /// Recheck the active advertisement and its exact approved binding.
    pub fn service(&self, publication: Publication) -> Result<Service> {
        call(
            Request::Status {
                device: self.generation.get(),
                publication: Some(publication),
            },
            None,
        )?
        .service
        .ok_or_else(protocol_error)
    }

    /// Acknowledges only a confirmed withdrawal on this device. Recent
    /// retries return the same outcome. Unknown or expired IDs fail closed.
    pub fn withdraw(&self, publication: Publication) -> Result<()> {
        call(
            Request::Withdraw {
                device: self.generation.get(),
                publication,
            },
            None,
        )
        .map(drop)
    }

    /// Explicit request to obtain or renew a certificate. None is only for
    /// the enabled dashboard. Names can appear in public certificate logs.
    pub fn certificate(&self, publication: Option<Publication>) -> Result<Certificate> {
        let pair = call(
            Request::Certificate {
                device: self.generation.get(),
                publication,
            },
            None,
        )?
        .certificate
        .ok_or_else(protocol_error)?;
        Ok(Certificate {
            chain: pair.chain,
            key: Zeroizing::new(pair.key),
        })
    }

    /// Wait up to one second. A timeout returns Ok(None).
    pub fn accept(&self) -> Result<Option<Incoming>> {
        let (tls, other) = UnixStream::pair().map_err(|_| protocol_error())?;
        let result = call(
            Request::Accept {
                device: self.generation.get(),
            },
            Some(&other),
        );
        let meta = match result {
            Err(e) if e.code() == "idle" => return Ok(None),
            other => other?.stream.ok_or_else(protocol_error)?,
        };
        let listener = match (NonZeroU64::new(meta.service), meta.fqdn.is_empty()) {
            (None, true) => Destination::Node,
            (Some(id), false) => Destination::Service {
                publication: Publication(id),
                fqdn: meta.fqdn,
            },
            _ => return Err(protocol_error()),
        };
        if meta.control_only && meta.control.is_none() {
            return Err(protocol_error());
        }
        if let Some(authority) = &meta.control
            && (listener != Destination::Node
                || authority.binding.node != meta.peer.node
                || authority.binding.user.get() != meta.peer.user)
        {
            return Err(protocol_error());
        }
        Ok(Some(Incoming {
            tls,
            peer: meta.peer,
            control: meta.control,
            control_only: meta.control_only,
            source: meta.source,
            destination: meta.destination,
            listener,
        }))
    }

    /// Check that this exact transport peer is still monitored and online.
    /// Uses local SDK observations, including between browser connections.
    /// This neither renews the peer's lifetime nor grants review access.
    pub fn review_peer(&self, peer: &Peer) -> Result<()> {
        call(
            Request::ReviewPeer {
                device: self.generation.get(),
                peer,
            },
            None,
        )
        .map(drop)
    }

    /// Recheck the exact dashboard incarnation against the embedded SDK.
    /// This also arms idle monitoring until explicit removal. Check before
    /// committing a terminal approval and at each protected operation.
    pub fn recheck(&self, authority: &Authority) -> Result<()> {
        call(
            Request::Recheck {
                device: self.generation.get(),
                authority,
            },
            None,
        )
        .map(drop)
    }

    /// Arm monitoring from protected storage before serving the dashboard.
    /// This issues no proof, browser session or authorization to dispatch.
    pub fn restore_control(&self, binding: &Binding) -> Result<()> {
        call(
            Request::RestoreControl {
                device: self.generation.get(),
                binding,
            },
            None,
        )
        .map(drop)
    }

    /// Stop monitoring only after serialized removal of the binding and any
    /// pending ceremonies. Refuses to discard unacknowledged events.
    pub fn forget_control(&self, binding: &Binding) -> Result<()> {
        call(
            Request::ForgetControl {
                device: self.generation.get(),
                binding,
            },
            None,
        )
        .map(drop)
    }

    /// Peek at the oldest pending loss. A single coordinator must keep
    /// draining and committing these. Any error closes dashboard admission
    /// until the coordinator has reconciled the affected records.
    pub fn loss(&self) -> Result<Option<Loss>> {
        Ok(call(
            Request::Loss {
                device: self.generation.get(),
            },
            None,
        )?
        .loss)
    }

    /// Acknowledge only after applying the loss and persisting its effects.
    pub fn acknowledge(&self, loss: &Loss) -> Result<()> {
        call(
            Request::Acknowledge {
                device: self.generation.get(),
                ticket: loss.ticket,
            },
            None,
        )
        .map(drop)
    }

    /// Withdraw listeners and verify cleanup while retaining the identity.
    /// Dropping a handle is best effort. Resolve an uncertain withdrawal
    /// only after a fresh, verified [Self::open] of the same identity.
    pub fn close(mut self) -> Result<()> {
        self.closed = true;
        call(
            Request::Close {
                device: self.generation.get(),
            },
            None,
        )
        .map(drop)
    }

    /// Explicit uninstall only. Dropping the handle normally retains identity.
    pub fn logout(mut self) -> Result<()> {
        let device = self.generation.get();
        self.closed = true;
        call(Request::Logout { device }, None).map(drop)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        let _ = call(
            Request::Close {
                device: self.generation.get(),
            },
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ingests_go_stream_metadata() {
        let response: Response =
            serde_json::from_slice(include_bytes!("testdata/stream.json")).unwrap();
        let stream = response.stream.unwrap();
        assert_eq!(stream.fqdn, "app-abcdef2345.tail-test.ts.net");
        assert_eq!(stream.peer.node, "client");
        assert_eq!(stream.peer.user, 27);
        assert_eq!(stream.peer.incarnation.get(), 14);
        assert!(!stream.control_only);
        assert_eq!(stream.service, 7);
        assert!(stream.source.is_ipv6());
        assert_eq!(stream.destination.port(), 443);
    }

    #[test]
    fn linked_transport_rejects_unprovisioned_state_offline() {
        let config = Config {
            directory: PathBuf::from("/no/state"),
            name: "invalid".into(),
            names: Naming::Services,
            dashboard: true,
        };
        assert_eq!(
            Device::enroll(&config, "redacted").unwrap_err().code(),
            "policy_denied"
        );
        let id = Identity {
            tailnet: "fixture".to_owned(),
            node: "fixture".to_owned(),
            fqdn: "invalid".to_owned(),
            ips: vec![],
        };
        assert_eq!(
            Device::open(&config, &id).err().unwrap().code(),
            "policy_denied"
        );
        assert_eq!(
            call(Request::Accept { device: 1 }, None)
                .err()
                .unwrap()
                .code(),
            "device_closed"
        );
    }
}
