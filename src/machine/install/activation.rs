//! The edge inherits the exact loopback pair. Port 443 needs no capabilities
//! in Parcela itself. Verify descriptors before converting them for Tokio.
use super::Machine;
use anyhow::{Context, Result, ensure};
use std::{
    env, io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener},
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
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
    ensure!(
        env::var("LISTEN_PID")
            .ok()
            .and_then(|pid| pid.parse::<u32>().ok())
            == Some(std::process::id())
            && env::var("LISTEN_FDS").as_deref() == Ok("2"),
        "expected two systemd listeners for this edge process"
    );
    pair([owned(3)?, owned(4)?], machine.local.port)
}

fn owned(raw: RawFd) -> Result<TcpListener> {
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

fn pair(mut listeners: [TcpListener; 2], port: u16) -> Result<[TcpListener; 2]> {
    if listeners[0].local_addr()?.is_ipv6() {
        listeners.swap(0, 1);
    }
    for (listener, expected) in listeners.iter().zip(addresses(port)) {
        ensure!(
            listener.local_addr()? == expected
                && option(listener, libc::SO_PROTOCOL)? == libc::IPPROTO_TCP
                && option(listener, libc::SO_ACCEPTCONN)? == 1
                && option(listener, libc::SO_REUSEPORT)? == 0,
            "expected an exclusive TCP listener on {expected}"
        );
        listener
            .set_nonblocking(true)
            .context("configure inherited HTTPS socket")?;
    }
    Ok(listeners)
}
