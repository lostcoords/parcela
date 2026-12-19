//! Inspect all TCP listeners, including unused launchd sockets, through
//! the SDK's packed pcblist64 ABI. A table snapshot is never a reservation.
use super::super::activation::addresses;
use crate::process::{ListeningSocket as Entry, darwin_listeners as inspect};
use anyhow::{Result, ensure};
use std::collections::HashSet;

fn check(port: u16, rows: &[Entry], managed: bool) -> Result<bool> {
    let pair = addresses(port);
    let mut seen = HashSet::new();
    for row in rows {
        let addr = row.address;
        let canonical = std::net::SocketAddr::new(addr.ip().to_canonical(), addr.port());
        if !canonical.ip().is_unspecified() && !pair.contains(&canonical) {
            continue;
        }
        ensure!(
            managed && pair.contains(&addr) && row.uid == 0 && !row.reusable && seen.insert(addr),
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
    use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream, UdpSocket};

    #[test]
    fn exact_root_pair_excludes_wildcards_reuse_and_partial_claims() -> Result<()> {
        let port = 1443;
        let [first, second] = addresses(port);
        let v4 = Entry {
            address: first,
            uid: 0,
            reusable: false,
        };
        let v6 = Entry {
            address: second,
            ..v4
        };
        assert!(check(port, &[], false).is_ok_and(|claimed| !claimed));
        assert!(check(port, &[v4, v6], true)?);
        assert!(check(port, &[v6, v4], false).is_err());
        for bad in [
            Entry {
                address: (Ipv4Addr::UNSPECIFIED, port).into(),
                ..v4
            },
            Entry {
                address: (Ipv6Addr::UNSPECIFIED, port).into(),
                ..v6
            },
            Entry {
                reusable: true,
                ..v4
            },
            Entry { uid: 501, ..v4 },
            Entry {
                address: (Ipv4Addr::LOCALHOST.to_ipv6_mapped(), port).into(),
                ..v6
            },
        ] {
            assert!(check(port, &[v4, v6, bad], true).is_err());
            assert!(check(port, &[bad, v6], true).is_err());
        }
        assert!(check(port, &[v6], true).is_err());
        let other = Entry {
            address: ([100, 64, 0, 1], port).into(),
            ..v4
        };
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
            assert!(snapshot.iter().any(|s| s.address == expected
                && s.uid == crate::machine::ipc::uid()
                && !s.reusable));
        }
        assert!(reserved(port, false).is_err());
        assert!(reserved(port, true).is_err());
        assert_eq!(a.local_addr()?, v4);
        assert_eq!(b.local_addr()?, v6);
        // Inspect during a burst of accepts. A half-born accepted socket
        // can briefly appear with LISTEN state but without SO_ACCEPTCONN.
        std::thread::scope(|threads| -> Result<()> {
            let busy = threads.spawn(|| -> Result<()> {
                for _ in 0..128 {
                    let stream = TcpStream::connect(v4)?;
                    let _peer = a.accept()?;
                    drop(stream);
                }
                Ok(())
            });
            for _ in 0..32 {
                assert_eq!(inspect(port)?.len(), 2);
            }
            busy.join().unwrap()?;
            Ok(())
        })
    }
}
