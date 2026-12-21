use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    os::fd::{FromRawFd, OwnedFd},
};
/// Check the same bind a project can make without SO_REUSEADDR. HTTP
/// servers can also use plain sockets. Never accept a connection here.
pub(crate) fn available_for_project(port: u16) -> bool {
    let Ok(_v4) = bind_only((Ipv4Addr::LOCALHOST, port).into()) else {
        return false;
    };
    bind_only((Ipv6Addr::LOCALHOST, port).into()).is_ok()
}

/// Never listen, so a wildcard probe accepts nothing.
fn bind_only(address: SocketAddr) -> std::io::Result<OwnedFd> {
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let length = match address {
        SocketAddr::V4(address) => {
            let raw = unsafe { &mut *(&mut storage as *mut _ as *mut libc::sockaddr_in) };
            raw.sin_family = libc::AF_INET as _;
            raw.sin_port = address.port().to_be();
            raw.sin_addr.s_addr = u32::from(*address.ip()).to_be();
            std::mem::size_of::<libc::sockaddr_in>()
        }
        SocketAddr::V6(address) => {
            let raw = unsafe { &mut *(&mut storage as *mut _ as *mut libc::sockaddr_in6) };
            raw.sin6_family = libc::AF_INET6 as _;
            raw.sin6_port = address.port().to_be();
            raw.sin6_addr.s6_addr = address.ip().octets();
            std::mem::size_of::<libc::sockaddr_in6>()
        }
    };
    #[cfg(any(target_os = "macos", target_os = "freebsd"))]
    {
        storage.ss_len = length as u8;
    }
    // A child launched while probing must not retain the port across exec.
    #[cfg(target_os = "linux")]
    let kind = libc::SOCK_STREAM | libc::SOCK_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let kind = libc::SOCK_STREAM;
    let fd = unsafe { libc::socket(storage.ss_family as _, kind, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    #[cfg(not(target_os = "linux"))]
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let enable: libc::c_int = 0;
    let bound = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            (&enable as *const libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        ) == 0
            && libc::bind(
                fd,
                (&storage as *const libc::sockaddr_storage).cast(),
                length as libc::socklen_t,
            ) == 0
    };
    if bound {
        Ok(socket)
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_socket_is_closed_on_exec() {
        use std::os::fd::AsRawFd;
        let probe = bind_only((Ipv4Addr::LOCALHOST, 0).into()).unwrap();
        let flags = unsafe { libc::fcntl(probe.as_raw_fd(), libc::F_GETFD) };
        assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
    }
}
