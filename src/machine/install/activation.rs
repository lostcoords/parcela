//! The edge inherits the exact loopback pair. Port 443 needs no capabilities
//! in Parcela itself. Verify descriptors before converting them for Tokio.
use super::Machine;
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

pub(super) fn listeners(machine: &Machine) -> Result<[TcpListener; 2]> {
    // SAFETY: geteuid has no parameters or failure case.
    ensure!(
        unsafe { libc::geteuid() } == machine.edge_uid,
        "edge service identity mismatch"
    );
    pair(inherited()?, machine.local.port)
}

#[cfg(target_os = "linux")]
fn inherited() -> Result<[TcpListener; 2]> {
    use std::env;
    ensure!(
        env::var("LISTEN_PID")
            .ok()
            .and_then(|pid| pid.parse::<u32>().ok())
            == Some(std::process::id())
            && env::var("LISTEN_FDS").as_deref() == Ok("2"),
        "expected two systemd listeners for this edge process"
    );
    Ok([owned(3)?, owned(4)?])
}

#[cfg(target_os = "linux")]
fn owned(raw: std::os::fd::RawFd) -> Result<TcpListener> {
    // Duplicate instead of taking ownership of an arbitrary integer. Both
    // copies must stay out of any future exec.
    // SAFETY: integer-only fcntl operations on inherited descriptors.
    let fd = unsafe {
        if libc::fcntl(raw, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
            return Err(io::Error::last_os_error().into());
        }
        libc::fcntl(raw, libc::F_DUPFD_CLOEXEC, 5)
    };
    if fd == -1 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: successful F_DUPFD_CLOEXEC creates a fresh owned descriptor.
    Ok(TcpListener::from(unsafe { OwnedFd::from_raw_fd(fd) }))
}

#[cfg(target_os = "macos")]
fn inherited() -> Result<[TcpListener; 2]> {
    unsafe extern "C" {
        fn parcela_activate_https(pair: *mut i32) -> i32;
    }
    let mut raw = [-1; 2];
    // SAFETY: the output has space for two descriptors. The adapter closes
    // all returned descriptors on failure and frees launchd's allocation.
    let error = unsafe { parcela_activate_https(raw.as_mut_ptr()) };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error))
            .context("expected two launchd HTTPS sockets");
    }
    // SAFETY: launch_activate_socket transferred two distinct descriptors.
    Ok(raw.map(|fd| TcpListener::from(unsafe { OwnedFd::from_raw_fd(fd) })))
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

fn pair(mut listeners: [TcpListener; 2], port: u16) -> Result<[TcpListener; 2]> {
    if listeners[0].local_addr()?.is_ipv6() {
        listeners.swap(0, 1);
    }
    for (listener, expected) in listeners.iter().zip(addresses(port)) {
        ensure!(
            listener.local_addr()? == expected && exclusive_tcp(listener)?,
            "expected an exclusive TCP listener on {expected}"
        );
        listener
            .set_nonblocking(true)
            .context("configure inherited HTTPS socket")?;
    }
    Ok(listeners)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(inherited().is_err());
        Ok(())
    }
}
