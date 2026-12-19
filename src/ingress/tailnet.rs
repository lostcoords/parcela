//! Private app ingress. Compiled only for the isolated transport check.
//! The trusted adapter supplies the enrolled device and the original,
//! verified stream metadata. No account, project or HTTP input reaches here.
use super::{
    Binding, Claim, Edge, Entry, Names, Reservation, ServerLifetime, Source, issuer, policy,
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    num::NonZeroU64,
    os::unix::net::UnixStream,
    sync::Arc,
};
use uuid::Uuid;

pub enum Naming {
    Services,
    /// Exact, non-overlapping zones keyed by the enrolled account.
    Domains(HashMap<Uuid, String>),
}

pub struct Device {
    pub tailnet: String,
    pub fqdn: String,
    pub ips: Vec<IpAddr>,
}

/// The adapter generates a fresh publication on every Service activation.
pub struct Service {
    pub publication: NonZeroU64,
    pub ips: Vec<IpAddr>,
}

pub struct Peer {
    tailnet: String,
    node: String,
    user: NonZeroU64,
    incarnation: NonZeroU64,
}

impl Peer {
    pub fn node(&self) -> &str {
        &self.node
    }

    pub fn user(&self) -> u64 {
        self.user.get()
    }

    /// Both address families share an identity only while the transport
    /// continuously verifies it. A rejoining peer must pair again.
    pub fn identity(&self) -> String {
        format!(
            "tsnet/{}/{}/{}/{}",
            self.tailnet, self.node, self.user, self.incarnation
        )
    }
}

pub struct Evidence {
    pub peer: Peer,
    pub source: SocketAddr,
    pub destination: SocketAddr,
    /// None for a connection received on the embedded device itself.
    pub service: Option<(NonZeroU64, String)>,
}

pub struct Listener {
    _lifetime: ServerLifetime,
    edge: Edge,
    device: Device,
    naming: Naming,
}

fn valid_id(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn virtual_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]),
        IpAddr::V6(v6) => v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

fn valid_ips(ips: &[IpAddr]) -> bool {
    matches!(ips, [_] | [IpAddr::V4(_), IpAddr::V6(_)]) && ips.iter().copied().all(virtual_ip)
}

fn device_zone(fqdn: &str) -> Option<&str> {
    let (_, zone) = fqdn.split_once('.')?;
    let tailnet = zone.strip_suffix(".ts.net")?;
    (!tailnet.contains('.')).then_some(zone)
}

fn validate_zones(zones: &HashMap<Uuid, String>) -> Result<()> {
    ensure!(
        (1..=1024).contains(&zones.len()),
        "invalid number of account zones"
    );
    for (account, zone) in zones {
        ensure!(
            !account.is_nil()
                && issuer::external_name(zone)
                && zone != "ts.net"
                && !zone.ends_with(".ts.net"),
            "invalid account zone"
        );
        let suffix = format!(".{zone}");
        ensure!(
            !zones.iter().any(|(other, name)| {
                other != account && (name == zone || name.ends_with(&suffix))
            }),
            "overlapping account zones"
        );
    }
    Ok(())
}

impl Listener {
    pub fn new(
        device: Device,
        naming: Naming,
        certs: Arc<dyn rustls::server::ResolvesServerCert>,
        provider: Arc<rustls::crypto::CryptoProvider>,
    ) -> Result<Self> {
        ensure!(
            valid_id(&device.tailnet)
                && issuer::external_name(&device.fqdn)
                && device_zone(&device.fqdn).is_some()
                && valid_ips(&device.ips),
            "invalid embedded device"
        );
        if let Naming::Domains(zones) = &naming {
            validate_zones(zones)?;
        }
        let (edge, lifetime) = Edge::new(443, certs, provider)?;
        Ok(Self {
            _lifetime: lifetime,
            edge,
            device,
            naming,
        })
    }

    pub fn peer(&self, node: &str, user: u64, incarnation: NonZeroU64) -> Result<Peer> {
        ensure!(valid_id(node), "invalid peer node");
        Ok(Peer {
            tailnet: self.device.tailnet.clone(),
            node: node.into(),
            user: NonZeroU64::new(user).context("invalid peer user")?,
            incarnation,
        })
    }

    /// Never hand the underlying registry to an account. Every binding on
    /// this listener requires browser admission, even on a permitted network.
    pub fn reserve(
        &self,
        name: &str,
        account: Uuid,
        id: Uuid,
        streams: usize,
        service: Option<Service>,
    ) -> Result<Claim> {
        ensure!(
            issuer::external_name(name) && name != self.device.fqdn,
            "invalid app hostname"
        );
        let (label, zone) = name.split_once('.').context("missing zone")?;
        let target = match (&self.naming, service) {
            (Naming::Services, Some(s)) => {
                let suffix = label.strip_prefix("app-").context("invalid Service name")?;
                ensure!(
                    suffix.len() == 10
                        && suffix
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
                        && device_zone(&self.device.fqdn) == Some(zone)
                        && valid_ips(&s.ips)
                        && !s.ips.iter().any(|ip| self.device.ips.contains(ip)),
                    "invalid Service binding"
                );
                Target::Service(s)
            }
            (Naming::Domains(zones), None) => {
                ensure!(
                    zones.get(&account).is_some_and(|z| z == zone),
                    "unassigned account zone"
                );
                Target::Device(self.device.ips.clone())
            }
            _ => anyhow::bail!("wrong naming policy"),
        };
        self.edge
            .routes
            .insert(name, account, id, streams, Binding::Tailnet(target))
    }

    pub fn retire(&self, claim: &Claim) -> bool {
        self.edge.routes.retire(claim)
    }

    /// The hostname and approved VIPs stay reserved to the same owner.
    /// Only the embedded device's monotonically increasing activation ID
    /// changes. An old handle or TLS connection cannot use the new slot.
    pub fn reactivate_service(&self, claim: &Claim, verified: Service) -> Result<Claim> {
        let mut names = self.edge.routes.names.write().expect("route directory");
        let old = names
            .entries
            .get(&claim.name)
            .filter(|entry| entry.owned_by(claim))
            .context("retired binding")?;
        let Binding::Tailnet(Target::Service(previous)) = &old.binding else {
            anyhow::bail!("expected Service binding");
        };
        ensure!(
            previous.ips == verified.ips && previous.publication < verified.publication,
            "changed VIPs or stale Service activation"
        );
        ensure!(
            old.reservation.current().is_none(),
            "Service still published"
        );
        let target = Target::Service(verified);
        target.check_unique(&names, &claim.name)?;
        let next = Arc::new(Entry::new(
            Binding::Tailnet(target),
            old.id,
            old.account,
            old.limits.clone(),
        ));
        let updated = Claim {
            reservation: Arc::downgrade(&next.reservation),
            ..claim.clone()
        };
        old._lifetime.send_replace(());
        names.entries.insert(claim.name.clone(), next);
        Ok(updated)
    }

    /// Bound queued handshakes before spawning work. Only an adapter-owned
    /// connected socket pair carries TLS. Never listen on a host address.
    pub fn accept(
        &self,
        tls: UnixStream,
        evidence: Evidence,
    ) -> Result<impl Future<Output = ()> + Send + 'static + use<>> {
        ensure!(
            evidence.peer.tailnet == self.device.tailnet
                && evidence.source.port() != 0
                && virtual_ip(evidence.source.ip())
                && evidence.source == SocketAddr::new(evidence.source.ip(), evidence.source.port())
                && evidence.destination == SocketAddr::new(evidence.destination.ip(), 443),
            "invalid stream evidence"
        );
        let global = self.edge.capacity.clone().try_acquire_owned()?;
        tls.set_nonblocking(true)?;
        let stream = tokio::net::UnixStream::from_std(tls)?;
        Ok(self
            .edge
            .clone()
            .serve(stream, Source::Tailnet(evidence), global))
    }
}

pub(super) enum Target {
    Device(Vec<IpAddr>),
    Service(Service),
}

impl Target {
    pub(super) fn check_unique(&self, names: &Names, hostname: &str) -> Result<()> {
        if let Self::Service(service) = self {
            for (name, entry) in &names.entries {
                if name != hostname
                    && let Binding::Tailnet(Self::Service(other)) = &entry.binding
                {
                    ensure!(
                        service.publication != other.publication
                            && !service.ips.iter().any(|ip| other.ips.contains(ip)),
                        "conflicting Service binding"
                    );
                }
            }
        }
        Ok(())
    }

    pub(super) fn admit(
        &self,
        name: String,
        evidence: Evidence,
        reservation: &Reservation,
    ) -> Option<(policy::Sni, IpAddr, String)> {
        let dst = evidence.destination.ip();
        match (self, evidence.service) {
            (Self::Device(ips), None) if ips.contains(&dst) => {}
            (Self::Service(s), Some((id, fqdn)))
                if id == s.publication && fqdn == name && s.ips.contains(&dst) => {}
            _ => return None,
        }
        reservation.current()?.grants?;
        Some((
            policy::Sni::private(name)?,
            evidence.source.ip(),
            evidence.peer.identity(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingress::{Access, Publication};
    use std::net::SocketAddrV4;

    const DEVICE: &str = "parcela-abcdefghij234567.tail-test.ts.net";
    const FIRST: &str = "app-abcdef2345.tail-test.ts.net";
    const SECOND: &str = "app-uvwxyz4567.tail-test.ts.net";

    fn listener(naming: Naming) -> Result<Listener> {
        Listener::new(
            Device {
                tailnet: "private".into(),
                fqdn: DEVICE.into(),
                ips: vec!["100.64.0.1".parse()?],
            },
            naming,
            Arc::new(rustls::server::ResolvesServerCertUsingSni::new()),
            Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
        )
    }

    fn service(id: u64, ip: &str) -> Option<Service> {
        Some(Service {
            publication: NonZeroU64::new(id).unwrap(),
            ips: vec![ip.parse().unwrap()],
        })
    }

    #[test]
    fn private_reservations_never_cross_local_or_account_boundaries() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let domains = |first: &str, second: &str| {
            listener(Naming::Domains(HashMap::from([
                (a, first.into()),
                (b, second.into()),
            ])))
        };
        for zone in [
            "dev.example",
            "nested.dev.example",
            "account.localhost",
            "tail-test.ts.net",
            "ts.net",
        ] {
            assert!(domains("dev.example", zone).is_err());
        }
        let apps = domains("dev-a.example", "dev-b.example").unwrap();
        let reserve = |name: &str| apps.reserve(name, a, Uuid::new_v4(), 1, None);
        for name in [
            "one.localhost",
            "one.local",
            DEVICE,
            FIRST,
            "two.dev-b.example",
            "nested.one.dev-a.example",
            "*.dev-a.example",
            "one.dev-a.example.",
        ] {
            assert!(reserve(name).is_err(), "{name}");
        }
        let name = "one.dev-a.example";
        assert!(
            apps.reserve(name, a, Uuid::new_v4(), 1, service(1, "100.64.0.2"))
                .is_err()
        );
        assert!(
            apps.edge
                .routes
                .reserve(name, a, Uuid::new_v4(), 1)
                .is_err()
        );
        assert!(policy::Sni::local(name.into()).is_none());
        assert!(policy::Sni::private("one.localhost".into()).is_none());
        let claim = reserve(name).unwrap();
        assert!(apps.retire(&claim));
        assert!(reserve(name).is_err());
    }

    #[test]
    fn services_require_an_opaque_label_and_unique_approved_destination() {
        let apps = listener(Naming::Services).unwrap();
        let reserve =
            |name: &str, service| apps.reserve(name, Uuid::new_v4(), Uuid::new_v4(), 1, service);
        for name in [
            DEVICE,
            "app-abcdefghij.other.ts.net",
            "shop-abcdef2345.tail-test.ts.net",
            "app-0123456789.tail-test.ts.net",
            "app-abcd.tail-test.ts.net",
        ] {
            assert!(reserve(name, service(1, "100.64.0.2")).is_err(), "{name}");
        }
        assert!(reserve(FIRST, None).is_err());
        for ip in ["100.64.0.1", "127.0.0.1", "::1", "192.0.2.2"] {
            assert!(reserve(FIRST, service(1, ip)).is_err());
        }
        reserve(FIRST, service(1, "100.64.0.2")).unwrap();
        assert!(reserve(SECOND, service(1, "100.64.0.3")).is_err());
        assert!(reserve(SECOND, service(2, "100.64.0.2")).is_err());
        reserve(SECOND, service(2, "100.64.0.3")).unwrap();
    }

    #[tokio::test]
    async fn a_live_grant_cannot_override_wrong_transport_evidence() {
        let apps = listener(Naming::Services).unwrap();
        let claim = apps
            .reserve(
                FIRST,
                Uuid::new_v4(),
                Uuid::new_v4(),
                1,
                service(7, "100.64.0.2"),
            )
            .unwrap();
        let run = Publication {
            run: 1,
            revision: 1,
        };
        let backend = Arc::new("127.0.0.1:29019".parse::<SocketAddrV4>().unwrap());
        let lease = claim.bind(run, backend, Access::Paired).unwrap();
        let entry = apps.edge.routes.entry(FIRST).unwrap();
        let Binding::Tailnet(target) = &entry.binding else {
            panic!("expected private target")
        };
        let incarnation = NonZeroU64::new(5).unwrap();
        let peer = || apps.peer("peer", 27, incarnation).unwrap();
        let _grant = lease
            .approve(
                &peer().identity(),
                &"x".repeat(32),
                std::time::Duration::from_secs(60),
            )
            .unwrap();
        let evidence = |id, host: &str, ip: &str| Evidence {
            peer: peer(),
            source: "100.64.0.8:45678".parse().unwrap(),
            destination: ip.parse().unwrap(),
            service: NonZeroU64::new(id).map(|id| (id, host.into())),
        };
        let admits = |evidence| {
            target
                .admit(FIRST.into(), evidence, &entry.reservation)
                .is_some()
        };
        assert!(admits(evidence(7, FIRST, "100.64.0.2:443")));
        assert!(!admits(evidence(0, FIRST, "100.64.0.2:443")));
        assert!(!admits(evidence(8, FIRST, "100.64.0.2:443")));
        assert!(!admits(evidence(7, SECOND, "100.64.0.2:443")));
        assert!(!admits(evidence(7, FIRST, "100.64.0.3:443")));
        let (tls, _other) = UnixStream::pair().unwrap();
        assert!(
            apps.accept(tls, evidence(7, FIRST, "100.64.0.2:1443"))
                .is_err()
        );
        assert!(apps.peer("peer", 0, incarnation).is_err());
        assert!(apps.peer("other/peer", 27, incarnation).is_err());
        assert_ne!(
            peer().identity(),
            apps.peer("peer", 27, NonZeroU64::new(6).unwrap())
                .unwrap()
                .identity()
        );
        assert!(
            apps.reactivate_service(&claim, service(8, "100.64.0.2").unwrap())
                .is_err()
        );
        drop(lease);
        assert!(!admits(evidence(7, FIRST, "100.64.0.2:443")));
        for stale in [
            service(7, "100.64.0.2"),
            service(6, "100.64.0.2"),
            service(8, "100.64.0.3"),
        ] {
            assert!(apps.reactivate_service(&claim, stale.unwrap()).is_err());
        }
        let updated = apps
            .reactivate_service(&claim, service(8, "100.64.0.2").unwrap())
            .unwrap();
        assert!(!apps.retire(&claim));
        assert!(
            apps.reactivate_service(&claim, service(9, "100.64.0.2").unwrap())
                .is_err()
        );
        assert!(apps.retire(&updated));
    }
}
