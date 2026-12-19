//! Pin the socket in the kernel. Subscribe before inspecting the interface
//! so a rapid remove and re-add cannot pass a later address snapshot.
use super::Network;
use anyhow::{Context, Result, ensure};
use std::{
    ffi::{CStr, CString},
    io,
    net::Ipv4Addr,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};
use tokio::{
    io::{Interest, unix::AsyncFd},
    net::{TcpListener, TcpSocket},
};

pub(super) struct Link {
    pub index: u32,
    pub network: Network,
    events: AsyncFd<OwnedFd>,
}

fn usable(flags: u32) -> bool {
    let required = (libc::IFF_UP | libc::IFF_RUNNING | libc::IFF_MULTICAST) as u32;
    let forbidden = (libc::IFF_LOOPBACK | libc::IFF_POINTOPOINT) as u32;
    flags & required == required && flags & forbidden == 0
}

fn assigned(network: &Network) -> Result<u32> {
    let name = CString::new(network.interface.as_str())?;
    let mut list = std::ptr::null_mut();
    // SAFETY: the name is NUL terminated. The system initializes the linked
    // list on success. All borrows end before the single freeifaddrs below.
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    ensure!(index > 0, "LAN interface is missing");
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut found = false;
    let mut current = list;
    while !current.is_null() {
        // SAFETY: AF_INET entries hold sockaddr_in and ifa_name is a C string.
        let entry = unsafe { &*current };
        current = entry.ifa_next;
        let ipv4 = |ptr: *const libc::sockaddr| {
            if !ptr.is_null() && unsafe { (*ptr).sa_family as i32 == libc::AF_INET } {
                let addr = unsafe { (*ptr.cast::<libc::sockaddr_in>()).sin_addr.s_addr };
                Some(Ipv4Addr::from(addr.to_ne_bytes()))
            } else {
                None
            }
        };
        if ipv4(entry.ifa_addr) != Some(network.address) {
            continue;
        }
        // An address assigned twice cannot be used to select an interface.
        if found
            || !usable(entry.ifa_flags)
            || entry.ifa_name.is_null()
            || unsafe { CStr::from_ptr(entry.ifa_name) } != name.as_c_str()
            || ipv4(entry.ifa_netmask) != Some(Ipv4Addr::from(u32::MAX << (32 - network.prefix)))
        {
            found = false;
            break;
        }
        found = true;
    }
    // SAFETY: list is the successful getifaddrs result and has no remaining borrows.
    unsafe { libc::freeifaddrs(list) };
    ensure!(
        found,
        "LAN address, prefix or interface is unavailable or ambiguous"
    );
    Ok(index)
}

fn subscribe() -> io::Result<AsyncFd<OwnedFd>> {
    // SAFETY: socket has no pointer arguments. Take ownership exactly once.
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            libc::NETLINK_ROUTE,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: zero is a valid value for all numeric sockaddr_nl fields.
    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as _;
    addr.nl_groups = (libc::RTMGRP_LINK | libc::RTMGRP_IPV4_IFADDR) as _;
    // SAFETY: bind reads precisely this initialized address.
    if unsafe {
        libc::bind(
            fd.as_raw_fd(),
            (&raw const addr).cast(),
            size_of_val(&addr) as _,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OwnedFd keeps the same descriptor open until AsyncFd drops.
    Ok(unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE)? })
}

fn receive(fd: &OwnedFd, packet: &mut [u8]) -> io::Result<usize> {
    // SAFETY: the kernel writes to our buffer and initialized sender struct.
    // MSG_TRUNC reports the original size so a lost event fails closed.
    let mut sender: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    let mut length = size_of_val(&sender) as libc::socklen_t;
    let count = unsafe {
        libc::recvfrom(
            fd.as_raw_fd(),
            packet.as_mut_ptr().cast(),
            packet.len(),
            libc::MSG_TRUNC,
            (&raw mut sender).cast(),
            &mut length,
        )
    };
    if count < 0 {
        return Err(io::Error::last_os_error());
    }
    if sender.nl_pid != 0
        || length as usize != size_of_val(&sender)
        || !(1..=packet.len()).contains(&(count as usize))
    {
        return Err(io::Error::other("invalid interface notification"));
    }
    Ok(count as usize)
}

// RTNETLINK headers and attributes are host-endian and four-byte aligned.
// Handle deletions from the event itself, even if the address is back up.
fn intact(mut packet: &[u8], network: &Network, index: u32) -> Result<()> {
    while !packet.is_empty() {
        ensure!(packet.len() >= 16, "short netlink header");
        let size = u32::from_ne_bytes(packet[..4].try_into()?) as usize;
        let body = packet.get(16..size).context("invalid netlink message")?;
        match u16::from_ne_bytes(packet[4..6].try_into()?) {
            op @ (libc::RTM_DELLINK | libc::RTM_NEWLINK) => {
                ensure!(body.len() >= 16, "short link notification");
                let link = u32::from_ne_bytes(body[4..8].try_into()?);
                let flags = u32::from_ne_bytes(body[8..12].try_into()?);
                ensure!(
                    link != index || (op == libc::RTM_NEWLINK && usable(flags)),
                    "LAN link changed"
                );
            }
            libc::RTM_DELADDR => {
                ensure!(body.len() >= 8, "short address notification");
                if u32::from_ne_bytes(body[4..8].try_into()?) == index {
                    let mut attrs = &body[8..];
                    while !attrs.is_empty() {
                        ensure!(attrs.len() >= 4, "short address attribute");
                        let len = usize::from(u16::from_ne_bytes(attrs[..2].try_into()?));
                        let value = attrs.get(4..len).context("invalid address attribute")?;
                        let kind = u16::from_ne_bytes(attrs[2..4].try_into()?);
                        ensure!(
                            !matches!(kind, libc::IFA_LOCAL | libc::IFA_ADDRESS)
                                || value != network.address.octets(),
                            "LAN address removed"
                        );
                        attrs = attrs
                            .get(len.next_multiple_of(4)..)
                            .context("truncated attribute")?;
                    }
                }
            }
            libc::RTM_NEWADDR => {}
            _ => anyhow::bail!("unexpected interface notification"),
        }
        packet = packet
            .get(size.next_multiple_of(4)..)
            .context("truncated notification")?;
    }
    Ok(())
}

impl Link {
    pub fn bind(network: &Network, port: u16) -> Result<(Self, TcpListener)> {
        network.validate()?;
        ensure!(
            port == 443 || port >= 1024,
            "expected LAN port 443 or an unprivileged port"
        );
        let events = subscribe().context("monitor LAN interface")?;
        let index = assigned(network)?;
        let socket = TcpSocket::new_v4()?;
        let device = network.interface.as_bytes();
        socket
            .bind_device(Some(device))
            .context("pin LAN socket to interface")?;
        ensure!(
            socket.device()?.as_deref() == Some(device),
            "LAN device binding changed"
        );
        socket.bind((network.address, port).into())?;
        ensure!(assigned(network)? == index, "LAN interface replaced");
        let socket = socket.listen(128)?;
        Ok((
            Self {
                index,
                network: network.clone(),
                events,
            },
            socket,
        ))
    }

    pub async fn monitor(&self) -> Result<()> {
        let mut bytes = vec![0; 65536];
        loop {
            let length = self
                .events
                .async_io(Interest::READABLE, |fd| receive(fd, &mut bytes))
                .await?;
            intact(&bytes[..length], &self.network, self.index)?;
            ensure!(
                assigned(&self.network)? == self.index,
                "LAN interface replaced"
            );
        }
    }
}
