//! Explicit, single-link IPv4 sharing. Parsing administrator policy is
//! offline on every platform. Only a Linux build with the separate LAN
//! feature can bind an interface or talk to Avahi.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

#[cfg(all(target_os = "linux", feature = "native-lan"))]
mod discovery;
#[cfg(all(target_os = "linux", feature = "native-lan"))]
mod link;
#[cfg(all(target_os = "linux", feature = "native-lan"))]
mod linux;
#[cfg(all(target_os = "linux", feature = "native-lan"))]
pub use discovery::Advertisement;
#[cfg(all(target_os = "linux", feature = "native-lan"))]
pub use linux::Listener;
#[cfg(all(target_os = "linux", feature = "native-lan"))]
pub(super) use linux::Target;

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Network {
    /// Existing private network interface for LAN sharing.
    #[cfg_attr(test, schemars(regex(pattern = "^[A-Za-z0-9][A-Za-z0-9_.-]{0,14}$")))]
    pub interface: String,
    /// IPv4 host address assigned to this interface on an entirely private RFC 1918 subnet.
    pub address: Ipv4Addr,
    /// Subnet prefix length in bits.
    #[cfg_attr(test, schemars(range(min = 8, max = 30)))]
    pub prefix: u8,
}

impl Network {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=15).contains(&self.interface.len())
                && self.interface.as_bytes()[0].is_ascii_alphanumeric()
                && self
                    .interface
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                && !matches!(self.interface.as_str(), "lo" | "all" | "any" | "default"),
            "invalid LAN interface"
        );
        ensure!(
            (8..=30).contains(&self.prefix),
            "LAN prefix must be 8 to 30"
        );
        let (base, broadcast) = self.range();
        ensure!(
            base.is_private()
                && broadcast.is_private()
                && base < self.address
                && self.address < broadcast,
            "expected a host on an entirely private RFC 1918 subnet"
        );
        Ok(())
    }

    fn range(&self) -> (Ipv4Addr, Ipv4Addr) {
        let mask = u32::MAX.checked_shr(self.prefix.into()).unwrap_or(0);
        let address = u32::from(self.address);
        ((address & !mask).into(), (address | mask).into())
    }

    pub fn subnet(&self) -> String {
        // Invalid, stale policy must never generate a broad firewall rule.
        if self.validate().is_err() {
            return "invalid".into();
        }
        format!("{}/{}", self.range().0, self.prefix)
    }

    #[cfg(any(test, all(target_os = "linux", feature = "native-lan")))]
    fn permits(&self, peer: Ipv4Addr) -> bool {
        let (base, broadcast) = self.range();
        peer != self.address && base < peer && peer < broadcast
    }
}

#[cfg(not(all(target_os = "linux", feature = "native-lan")))]
pub use unavailable::{Advertisement, Listener};
#[cfg(not(all(target_os = "linux", feature = "native-lan")))]
mod unavailable {
    use super::{Network, Result};
    use crate::ingress::{Claim, Registry, issuer::Certificates};
    use std::{convert::Infallible, sync::Arc};

    pub struct Listener(Infallible);
    pub struct Advertisement(Infallible);

    impl Listener {
        pub fn bind(
            _: &Network,
            _: u16,
            _: Arc<Certificates>,
            _: Arc<rustls::crypto::CryptoProvider>,
        ) -> Result<Self> {
            anyhow::bail!("native_lan_unavailable")
        }
        pub fn reserve(&self, _: &str, _: &Registry, _: &Claim) -> Result<Claim> {
            match self.0 {}
        }
        pub fn retire(&self, _: &Claim) -> bool {
            match self.0 {}
        }
        pub fn live(&self) -> bool {
            match self.0 {}
        }
        pub fn advertise(&self, _: &str) -> Result<Advertisement> {
            match self.0 {}
        }
    }
    impl Advertisement {
        pub(crate) fn worker(&self) -> std::sync::Weak<()> {
            match self.0 {}
        }
        pub fn ready(&self) -> bool {
            match self.0 {}
        }
        pub fn live(&self) -> bool {
            match self.0 {}
        }
        pub fn failure(&self) -> Option<&'static str> {
            match self.0 {}
        }
        pub async fn withdraw(self) -> Result<()> {
            match self.0 {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(ip: &str, prefix: u8) -> Network {
        Network {
            interface: "eth0.10".into(),
            address: ip.parse().unwrap(),
            prefix,
        }
    }

    #[test]
    fn require_a_private_host_and_private_subnet() {
        for (ip, prefix, cidr) in [
            ("10.23.45.67", 8, "10.0.0.0/8"),
            ("172.31.255.254", 12, "172.16.0.0/12"),
            ("192.168.8.129", 30, "192.168.8.128/30"),
        ] {
            let link = network(ip, prefix);
            link.validate().unwrap();
            assert_eq!(link.subnet(), cidr);
        }
        for (ip, prefix) in [
            ("192.168.1.0", 24),
            ("192.168.1.255", 24),
            ("10.0.0.1", 31),
            ("10.0.0.1", 0),
            ("10.0.0.1", 255),
            ("10.0.0.1", 7),
            ("172.20.0.1", 11),
            ("192.168.12.1", 15),
            ("172.32.0.1", 24),
            ("127.0.0.1", 8),
            ("100.64.1.1", 24),
            ("169.254.1.1", 24),
            ("203.0.113.1", 24),
            ("0.0.0.0", 24),
            ("224.0.0.1", 24),
        ] {
            let link = network(ip, prefix);
            assert!(link.validate().is_err(), "{ip}/{prefix}");
            assert_eq!(link.subnet(), "invalid");
        }
    }

    #[test]
    fn reject_ambiguous_interfaces_and_off_link_clients() {
        let mut link = network("192.168.1.9", 29);
        assert!(link.permits("192.168.1.14".parse().unwrap()));
        for last in [1, 7, 8, 9, 15, 16, 251] {
            assert!(!link.permits(Ipv4Addr::new(192, 168, 1, last)));
        }
        for name in [
            "",
            "lo",
            "any",
            "all",
            "default",
            ".",
            "..",
            "eth0:1",
            "eth 0",
            "en*",
            "foo/bar",
            "é",
            "a\nb",
            "a\0b",
            "-help",
            "1234567890123456",
        ] {
            link.interface = name.into();
            assert!(link.validate().is_err(), "{name:?}");
        }
        assert!(
            serde_json::from_str::<Network>(
                r#"{"interface":"en0","address":"10.0.0.1","prefix":24,"public":true}"#,
            )
            .is_err()
        );
    }

    #[test]
    fn service_handles_can_be_shared() {
        fn check<T: Send + Sync>() {}
        check::<Listener>();
        check::<Advertisement>();
    }
}
