//! Inspect all TCP listeners, including unused launchd sockets, through
//! the SDK's packed pcblist64 ABI. A table snapshot is never a reservation.
use super::super::activation::addresses;
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Entry {
    address: [u8; 16],
    family: u32,
    uid: u32,
    reuse: u32,
}

unsafe extern "C" {
    fn parcela_tcp_listeners(
        port: u16,
        rows: *mut Entry,
        capacity: usize,
        count: *mut usize,
    ) -> i32;
}

impl Entry {
    fn address(&self, port: u16) -> Result<SocketAddr> {
        let ip = match self.family {
            4 => IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(&self.address[..4])?)),
            6 => IpAddr::V6(Ipv6Addr::from(self.address)),
            _ => anyhow::bail!("unknown TCP address family"),
        };
        Ok(SocketAddr::new(ip.to_canonical(), port))
    }
}

fn inspect(port: u16) -> Result<Vec<Entry>> {
    let mut rows = vec![Entry::default(); 1024];
    let mut count = 0;
    // SAFETY: the adapter writes at most capacity entries and sets count
    // only from validated Darwin TCP records for the selected port.
    let error = unsafe { parcela_tcp_listeners(port, rows.as_mut_ptr(), rows.len(), &mut count) };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error)).context("inspect Darwin TCP sockets");
    }
    ensure!(count <= rows.len(), "invalid TCP snapshot length");
    rows.truncate(count);
    Ok(rows)
}

fn check(port: u16, rows: &[Entry], managed: bool) -> Result<bool> {
    let pair = addresses(port);
    let mut seen = HashSet::new();
    for row in rows {
        let addr = row.address(port)?;
        if !addr.ip().is_unspecified() && !pair.contains(&addr) {
            continue;
        }
        ensure!(
            managed && pair.contains(&addr) && row.uid == 0 && row.reuse == 0 && seen.insert(addr),
            "TCP {addr} is occupied by UID {}. Keep the existing listener and choose another --port (1443 or a free high port).",
            row.uid
        );
    }
    ensure!(
        seen.is_empty() || seen.len() == 2,
        "incomplete launchd loopback socket pair on TCP {port}"
    );
    Ok(seen.len() == 2)
}

pub(super) fn reserved(port: u16, managed: bool) -> Result<bool> {
    check(port, &inspect(port)?, managed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, UdpSocket};

    #[test]
    fn exact_root_pair_excludes_wildcards_reuse_and_partial_claims() -> Result<()> {
        let port = 1443;
        let mut v4 = Entry {
            family: 4,
            ..Default::default()
        };
        v4.address[..4].copy_from_slice(&[127, 0, 0, 1]);
        let v6 = Entry {
            family: 6,
            address: Ipv6Addr::LOCALHOST.octets(),
            ..Default::default()
        };
        assert!(check(port, &[v4, v6], true)?);
        assert!(check(port, &[v6, v4], false).is_err());
        for bad in [
            Entry {
                address: [0; 16],
                ..v4
            },
            Entry {
                address: [0; 16],
                ..v6
            },
            Entry { reuse: 1, ..v4 },
            Entry { uid: 501, ..v4 },
            Entry {
                address: Ipv4Addr::LOCALHOST.to_ipv6_mapped().octets(),
                ..v6
            },
        ] {
            assert!(check(port, &[v4, v6, bad], true).is_err());
        }
        assert!(check(port, &[v6], true).is_err());
        let mut other = v4;
        other.address[..4].copy_from_slice(&[100, 64, 0, 1]);
        assert!(!check(port, &[other], false)?);
        Ok(())
    }

    #[test]
    #[ignore = "disposable Mac test directory with dedicated ports"]
    fn darwin_inspects_real_loopback_occupants_without_claiming_them() -> Result<()> {
        let port = 38437;
        let [v4, v6] = addresses(port);
        let _udp = UdpSocket::bind(v4)?;
        assert!(!reserved(port, false)?);
        let a = TcpListener::bind(v4)?;
        let b = TcpListener::bind(v6)?;
        let snapshot = inspect(port)?;
        assert_eq!(snapshot.len(), 2);
        for expected in [v4, v6] {
            assert!(
                snapshot
                    .iter()
                    .any(|s| s.address(port).ok() == Some(expected)
                        && s.uid == crate::machine::ipc::uid()
                        && s.reuse == 0)
            );
        }
        assert!(reserved(port, false).is_err());
        assert!(reserved(port, true).is_err());
        assert_eq!(a.local_addr()?, v4);
        assert_eq!(b.local_addr()?, v6);
        Ok(())
    }
}
