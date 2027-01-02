//! The edge inherits exact loopback pairs. Port 443 needs no capabilities
//! in Parcela itself. Verify descriptors before converting them for Tokio.
use super::{Machine, platform::Jobs};
use crate::machine::policy::Local;
use anyhow::{Context, Result, ensure};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

pub(super) fn addresses(port: u16) -> [SocketAddr; 2] {
    [
        (Ipv4Addr::LOCALHOST, port).into(),
        (Ipv6Addr::LOCALHOST, port).into(),
    ]
}

/// Check even the second port when the first has no reservation. An
/// occupied extra pair must fail preflight before changing the primary.
pub(super) fn reserved(jobs: &Jobs, local: Local, owned: &[Local]) -> Result<bool> {
    let mut ready = true;
    for port in local.ports() {
        let claim = jobs.check_port(port, owned);
        ready &= if port == 443 && local.extra() {
            claim.with_context(|| format!("another program uses TCP 443 on this computer. Keep it and use --https-443 false. Port {port} works without it", port = local.port))?
        } else {
            claim?
        };
    }
    Ok(ready)
}

pub(super) fn listeners(machine: &Machine) -> Result<Vec<TcpListener>> {
    // SAFETY: geteuid has no parameters or failure case.
    ensure!(
        unsafe { libc::geteuid() } == machine.edge_uid,
        "edge service identity mismatch"
    );
    let count = machine.local.ports().count() * 2;
    verify(inherited(count)?, machine.local.ports())
}

#[cfg(target_os = "linux")]
fn inherited(count: usize) -> Result<Vec<TcpListener>> {
    use std::env;
    ensure!(
        env::var("LISTEN_PID")
            .ok()
            .and_then(|pid| pid.parse::<u32>().ok())
            == Some(std::process::id())
            && env::var("LISTEN_FDS").ok().and_then(|n| n.parse().ok()) == Some(count),
        "expected {count} systemd listeners for this edge process"
    );
    (3..3 + i32::try_from(count)?).map(owned).collect()
}

#[cfg(target_os = "linux")]
fn owned(raw: std::os::fd::RawFd) -> Result<TcpListener> {
    // Duplicate instead of taking ownership of an arbitrary integer. Both
    // copies must stay out of any future exec. Duplicate above the entire
    // four-descriptor range so a missing descriptor cannot be filled in.
    // SAFETY: integer-only fcntl operations on inherited descriptors.
    let fd = unsafe {
        if libc::fcntl(raw, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
            return Err(io::Error::last_os_error().into());
        }
        libc::fcntl(raw, libc::F_DUPFD_CLOEXEC, 7)
    };
    if fd == -1 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: successful F_DUPFD_CLOEXEC creates a fresh owned descriptor.
    Ok(TcpListener::from(unsafe { OwnedFd::from_raw_fd(fd) }))
}

#[cfg(target_os = "macos")]
fn inherited(count: usize) -> Result<Vec<TcpListener>> {
    unsafe extern "C" {
        fn parcela_activate_https(listeners: *mut i32, expected: usize) -> i32;
    }
    let mut raw = vec![-1; count];
    // SAFETY: the output has space for count descriptors. The adapter closes
    // all returned descriptors on failure and frees launchd's allocation.
    let error = unsafe { parcela_activate_https(raw.as_mut_ptr(), count) };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error))
            .with_context(|| format!("expected {count} launchd HTTPS sockets"));
    }
    // SAFETY: launch_activate_socket transferred distinct descriptors.
    Ok(raw
        .into_iter()
        .map(|fd| TcpListener::from(unsafe { OwnedFd::from_raw_fd(fd) }))
        .collect())
}

#[cfg(target_os = "linux")]
fn option(listener: &TcpListener, option: i32) -> Result<i32> {
    let mut value: libc::c_int = 0;
    let mut size = size_of_val(&value) as libc::socklen_t;
    // SAFETY: value and size are valid writable outputs for these integer options.
    let rc = unsafe {
        libc::getsockopt(
            listener.as_raw_fd(),
            libc::SOL_SOCKET,
            option,
            (&raw mut value).cast(),
            &mut size,
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        size as usize == size_of_val(&value),
        "unexpected socket option length"
    );
    Ok(value)
}

#[cfg(target_os = "linux")]
fn exclusive_tcp(listener: &TcpListener) -> Result<bool> {
    Ok(option(listener, libc::SO_PROTOCOL)? == libc::IPPROTO_TCP
        && option(listener, libc::SO_ACCEPTCONN)? == 1
        && option(listener, libc::SO_REUSEPORT)? == 0)
}

#[cfg(target_os = "macos")]
fn exclusive_tcp(listener: &TcpListener) -> Result<bool> {
    unsafe extern "C" {
        fn parcela_tcp_listener(fd: i32) -> i32;
    }
    // SAFETY: the adapter only inspects this live socket descriptor.
    Ok(unsafe { parcela_tcp_listener(listener.as_raw_fd()) } == 0)
}

// Neither service manager is required to deliver descriptors in policy
// order. Consume each exact address once, rejecting duplicates and extras.
fn verify(
    mut listeners: Vec<TcpListener>,
    ports: impl IntoIterator<Item = u16>,
) -> Result<Vec<TcpListener>> {
    let mut ordered = Vec::with_capacity(listeners.len());
    for expected in ports.into_iter().flat_map(addresses) {
        let index = listeners
            .iter()
            .position(|socket| socket.local_addr().ok() == Some(expected))
            .with_context(|| format!("missing TCP listener on {expected}"))?;
        let listener = listeners.swap_remove(index);
        ensure!(
            exclusive_tcp(&listener)?,
            "expected an exclusive TCP listener on {expected}"
        );
        listener
            .set_nonblocking(true)
            .context("configure inherited HTTPS socket")?;
        ordered.push(listener);
    }
    ensure!(listeners.is_empty(), "unexpected extra listener");
    Ok(ordered)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(listeners: [TcpListener; 2], port: u16) -> Result<Vec<TcpListener>> {
        verify(listeners.into(), [port])
    }

    fn check_dashboard_pair(ipv4: TcpListener, ipv6: TcpListener, extra: u16) -> Result<()> {
        let port = ipv4.local_addr()?.port();
        let [v4, v6] = addresses(port);
        assert!(verify(vec![ipv4.try_clone()?, ipv6.try_clone()?], [port, extra]).is_err());
        let [other4, other6] = addresses(extra);
        let web4 = TcpListener::bind(other4)?;
        let web6 = TcpListener::bind(other6)?;
        let both = verify(vec![web6, ipv4, web4, ipv6], [port, extra])?;
        let actual = both
            .iter()
            .map(TcpListener::local_addr)
            .collect::<io::Result<Vec<_>>>()?;
        assert_eq!(actual, [v4, v6, other4, other6]);
        assert!(verify(both, [port]).is_err());
        Ok(())
    }

    /// Run with loopback enabled in a disposable network namespace.
    #[test]
    #[cfg(target_os = "linux")]
    #[ignore = "isolated network namespace only"]
    fn kernel_rejects_partial_or_mismatched_handoffs() {
        let port = 29_441;
        let [v4, v6] = addresses(port);
        let ipv4 = TcpListener::bind(v4).unwrap();
        let ipv6 = TcpListener::bind(v6).unwrap();
        let ipv4_copy = || owned(ipv4.as_raw_fd()).unwrap();
        let ipv6_copy = || owned(ipv6.as_raw_fd()).unwrap();
        let acquired = pair([ipv6_copy(), ipv4_copy()], port).unwrap();
        assert_eq!(acquired[0].local_addr().unwrap(), v4);
        assert_eq!(acquired[1].local_addr().unwrap(), v6);
        assert!(pair([ipv4_copy(), ipv4_copy()], port).is_err());
        assert!(pair([ipv4_copy(), ipv6_copy()], port + 1).is_err());
        let udp = std::net::UdpSocket::bind(v4).unwrap();
        assert!(pair([owned(udp.as_raw_fd()).unwrap(), ipv6_copy()], port).is_err());
        let foreign = TcpListener::bind(SocketAddr::from(([127, 0, 0, 2], port))).unwrap();
        assert!(pair([foreign, ipv6_copy()], port).is_err());
        check_dashboard_pair(ipv4, ipv6, port + 1).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "disposable Mac test directory with dedicated ports"]
    fn darwin_checks_real_tcp_descriptors_and_requires_launchd() -> Result<()> {
        let port = 38436;
        let [v4, v6] = addresses(port);
        let ipv4 = TcpListener::bind(v4)?;
        let ipv6 = TcpListener::bind(v6)?;
        let verified = pair([ipv6.try_clone()?, ipv4.try_clone()?], port)?;
        assert_eq!(verified[0].local_addr()?, v4);
        assert!(pair([ipv4.try_clone()?, ipv4.try_clone()?], port).is_err());
        assert!(pair([ipv4.try_clone()?, ipv6.try_clone()?], port + 1).is_err());
        let udp = std::net::UdpSocket::bind(v4)?;
        assert!(
            pair(
                [TcpListener::from(OwnedFd::from(udp)), ipv6.try_clone()?],
                port
            )
            .is_err()
        );
        assert!(inherited(2).is_err());
        check_dashboard_pair(ipv4, ipv6, 38438)?;
        assert!(inherited(4).is_err());
        Ok(())
    }
}
