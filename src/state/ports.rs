//! Backend port leases: a free loopback port per service endpoint and named port, held open
//! until the backend starts.
use crate::{
    project::config::Manifest,
    proxy::router::Router,
    state::registry::{Endpoint, Registry, Session, SessionStatus, Workspace},
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener},
    os::fd::{FromRawFd, OwnedFd},
};
use uuid::Uuid;

type Range = std::ops::RangeInclusive<u16>;
type Probe = fn(u16) -> Option<TcpListener>;

pub(crate) type Allocation = (Vec<Endpoint>, BTreeMap<String, u16>, Vec<TcpListener>);

/// Claim a free backend port for every service endpoint and named port, skipping every port
/// another active session leases. Named ports prefer the environment's previous in-range port.
pub(crate) fn allocate(
    registry: &Registry,
    manifest: &Manifest,
    workspace: &Workspace,
    router: Option<&Router>,
    port: Option<u16>,
    mut reusable: BTreeSet<u16>,
) -> Result<Allocation> {
    // The host's `ports.backend`, read where the run starts.
    let host = crate::state::host::Host::current()?;
    let range = host.backend_ports();
    let sessions = registry.sessions()?;
    // A crashed checkout retains its own leases until the owner lock is acquired
    // and shutdown completes. Those slots still have to pass the normal bind probe.
    let mut unavailable: BTreeSet<_> = sessions
        .iter()
        .filter(|session| {
            session.status != SessionStatus::Stopped && session.environment_id != workspace.id
        })
        .flat_map(Session::leased_ports)
        .collect();
    if let Some(path) = &host.sharing.service
        && let Ok(service) = crate::share::service::Binding::read(path)
    {
        unavailable.insert(service.tls_port);
    }
    reusable.retain(|p| !unavailable.contains(p));
    let mut probes = Vec::new();
    if let Some(requested) = port {
        ensure!(
            requested >= 1024 && router.is_none_or(|r| !r.listens_on(requested)),
            "--backend-port {requested} is the proxy's port or below 1024; pick another"
        );
        if !reusable.remove(&requested) {
            ensure!(
                !unavailable.contains(&requested),
                "--backend-port {requested} is leased by another environment; pick another"
            );
            probes.push(claim(requested).with_context(|| {
                format!(
                    "--backend-port {requested} is already in use by {}; pick another",
                    crate::process::port_holder(requested)
                )
            })?);
        }
        // An earlier service in name order must not take the default's explicit port.
        unavailable.insert(requested);
    }
    if let Some(router) = router {
        unavailable.insert(router.front_door.https);
    }
    reusable.retain(|p| range.contains(p) && router.is_none_or(|r| !r.listens_on(*p)));
    unavailable.extend(&reusable);
    let mut automatic = |preferred: Option<u16>, probe: Probe| -> Result<u16> {
        // These ports are already in unavailable, so a slot can only be counted once.
        if let Some(port) = reusable.pop_first() {
            return Ok(port);
        }
        let reused = preferred
            .filter(|p| range.contains(p) && !unavailable.contains(p))
            .and_then(probe);
        let probe = match reused {
            Some(probe) => probe,
            None => free_port(&range, &unavailable, probe)?,
        };
        let port = probe.local_addr()?.port();
        probes.push(probe);
        Ok(port)
    };
    let mut endpoints = Vec::new();
    for (service, hostname) in manifest.service_hosts(&workspace.hostname)? {
        let backend_port =
            match port.filter(|_| Some(service.as_str()) == manifest.default_service.as_deref()) {
                Some(port) => port,
                None => automatic(None, claim)?,
            };
        ensure!(
            backend_port >= 1024 && router.is_none_or(|router| !router.listens_on(backend_port)),
            "backend endpoint conflicts with privileged/router ports"
        );
        endpoints.push(Endpoint {
            service,
            public_url: router
                .context("HTTP service needs a router")?
                .url(&hostname),
            hostname,
            backend_port,
        });
    }
    let previous = sessions.iter().find(|s| s.environment_id == workspace.id);
    let mut ports = BTreeMap::new();
    for name in &manifest.ports {
        let preferred = previous.and_then(|s| s.ports.get(name)).copied();
        ports.insert(name.clone(), automatic(preferred, claim_named)?);
    }
    Ok((endpoints, ports, probes))
}

fn free_port(range: &Range, unavailable: &BTreeSet<u16>, probe: Probe) -> Result<TcpListener> {
    let start = range.start() + (Uuid::new_v4().as_u128() % range.len() as u128) as u16;
    candidates(range, start, unavailable)
        .find_map(probe)
        .with_context(|| {
            format!(
                "no free backend port in {}-{}; foreign listeners are never stopped",
                range.start(),
                range.end()
            )
        })
}

/// Every allowed backend port once, from `start` upward and wrapping, so concurrent
/// allocations rarely contend for the same port.
fn candidates<'a>(
    range: &Range,
    start: u16,
    unavailable: &'a BTreeSet<u16>,
) -> impl Iterator<Item = u16> + 'a {
    (start..=*range.end())
        .chain(*range.start()..start)
        .filter(|port| !unavailable.contains(port))
}

/// Hold `port` on 127.0.0.1 unless any socket owns it on a loopback or wildcard address.
/// std binds with SO_REUSEADDR, which lets 127.0.0.1 succeed beside a 0.0.0.0, [::] or [::1] owner.
pub(crate) fn claim(port: u16) -> Option<TcpListener> {
    claim_with_reuse(port, true)
}

// Named ports may serve programs that use plain sockets. A port in TIME_WAIT
// can pass std's SO_REUSEADDR probe but still fail for such a program.
fn claim_named(port: u16) -> Option<TcpListener> {
    claim_with_reuse(port, false)
}

fn claim_with_reuse(port: u16, reuse: bool) -> Option<TcpListener> {
    let addresses: [IpAddr; 3] = [
        Ipv4Addr::UNSPECIFIED.into(),
        Ipv6Addr::UNSPECIFIED.into(),
        Ipv6Addr::LOCALHOST.into(),
    ];
    let occupied = addresses.into_iter().any(|ip| {
        bind_only(SocketAddr::new(ip, port), reuse)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::AddrInUse)
    });
    if occupied {
        return None;
    }
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok()
}

/// Check the same bind a project can make without SO_REUSEADDR. HTTP
/// servers can also use plain sockets. Never accept a connection here.
pub(crate) fn available_for_project(port: u16) -> bool {
    let Ok(_v4) = bind_only((Ipv4Addr::LOCALHOST, port).into(), false) else {
        return false;
    };
    bind_only((Ipv6Addr::LOCALHOST, port).into(), false).is_ok()
}

/// Never listen, so a wildcard probe accepts nothing.
fn bind_only(address: SocketAddr, reuse: bool) -> std::io::Result<OwnedFd> {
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
    let enable: libc::c_int = reuse.into();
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
    use crate::state::host::BACKEND_PORTS;

    const IPV6_LOOPBACK_PORT: u16 = 47343;
    const IPV4_LOOPBACK_PORT: u16 = 47344;

    #[test]
    fn probe_socket_is_closed_on_exec() {
        use std::os::fd::AsRawFd;
        let probe = bind_only((Ipv4Addr::LOCALHOST, 0).into(), true).unwrap();
        let flags = unsafe { libc::fcntl(probe.as_raw_fd(), libc::F_GETFD) };
        assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn named_ports_exclude_time_wait_even_when_http_can_rebind() {
        use std::{io::Read, net::TcpStream};

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let mut peer = TcpStream::connect(address).unwrap();
        drop(listener.accept().unwrap());
        peer.read_to_end(&mut Vec::new()).unwrap();
        drop(peer);
        drop(listener);
        // A concurrent fork can temporarily hold the listener until exec.
        // Wait for HTTP reuse before checking the stricter named-port probe.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while claim(address.port()).is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "HTTP cannot reuse {address}"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(claim_named(address.port()).is_none());
    }

    #[test]
    fn candidates_cover_the_range_once_without_leased_ports() {
        let leased = BTreeSet::from([20000, 25000, 29999]);
        let ports: Vec<_> = candidates(&BACKEND_PORTS, 29998, &leased).collect();
        assert_eq!(&ports[..3], &[29998, 20001, 20002]);
        assert_eq!(ports.len(), BACKEND_PORTS.len() - leased.len());
        assert_eq!(ports.iter().collect::<BTreeSet<_>>().len(), ports.len());
        assert!(
            ports
                .iter()
                .all(|port| BACKEND_PORTS.contains(port) && !leased.contains(port))
        );
    }

    #[test]
    fn free_port_is_outside_the_ephemeral_ranges_and_skips_leases() {
        let leased: BTreeSet<_> = BACKEND_PORTS.filter(|port| port % 2 == 0).collect();
        let probe = free_port(&BACKEND_PORTS, &leased, claim).unwrap();
        let port = probe.local_addr().unwrap().port();
        assert!(BACKEND_PORTS.contains(&port) && port % 2 == 1, "{port}");
        assert!(probe.local_addr().unwrap().ip().is_loopback());
    }

    #[test]
    fn exhausted_range_is_a_clear_error() {
        let error =
            free_port(&(30000..=30001), &BTreeSet::from([30000, 30001]), claim).unwrap_err();
        assert_eq!(
            error.to_string(),
            "no free backend port in 30000-30001; foreign listeners are never stopped"
        );
    }

    #[test]
    fn a_port_listened_on_either_loopback_family_is_busy() {
        let _v6 = TcpListener::bind((Ipv6Addr::LOCALHOST, IPV6_LOOPBACK_PORT)).unwrap();
        assert!(claim(IPV6_LOOPBACK_PORT).is_none(), "[::1] listener");
        let _v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, IPV4_LOOPBACK_PORT)).unwrap();
        assert!(claim(IPV4_LOOPBACK_PORT).is_none(), "127.0.0.1 listener");
    }

    /// Bound without listening, so the wildcard owners accept nothing from the network.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_port_owned_on_a_wildcard_address_is_busy() {
        let _v4 = bind_only((Ipv4Addr::UNSPECIFIED, 47341).into(), true).unwrap();
        assert!(claim(47341).is_none(), "0.0.0.0 owner");
        let _v6 = bind_only((Ipv6Addr::UNSPECIFIED, 47342).into(), true).unwrap();
        assert!(claim(47342).is_none(), "[::] owner");
    }
}
