//! Linux SOCK_DIAG_BY_FAMILY. Use a filtered LISTEN dump to see *all*
//! owners, including other UIDs, and an exact reverse tuple to prove which
//! server accepted a connection. No scan of unrelated established traffic.
//! Wire offsets are from linux/{netlink,inet_diag}.h. Addresses and ports
//! are in network order, the other fields use the host's native order.

use anyhow::{Context, Result, bail, ensure};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

const SOCK_DIAG_BY_FAMILY: u16 = 20;
const ERROR: u16 = libc::NLMSG_ERROR as u16;
const DONE: u16 = libc::NLMSG_DONE as u16;
const TCP_ESTABLISHED: u8 = 1;
const TCP_LISTEN: u8 = 10;
const SEQUENCE: u32 = 1; // Each query opens a private, single-use socket.

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Socket {
    pub address: SocketAddr,
    pub inode: u32,
    pub uid: u32,
    pub cookie: u64,
}

pub(super) fn listeners(port: u16) -> Result<Vec<Socket>> {
    let mut result = Vec::new();
    for ip in [IpAddr::from([0; 4]), IpAddr::from([0; 16])] {
        let address = SocketAddr::new(ip, port);
        if let Some(socket) = (Query {
            address,
            client: None,
        })
        .execute()?
        {
            result.push(socket);
        }
    }
    Ok(result)
}

pub(super) fn connected(address: SocketAddr, client: SocketAddr) -> Result<Socket> {
    Query {
        address,
        client: Some(client),
    }
    .execute()?
    .context("backend connection disappeared")
}

// A connected UDP socket or a descriptor from another network namespace
// can have the same addresses. Bind the caller's FD to the TCP record too.
pub(super) fn verify_client(
    stream: &std::net::TcpStream,
    client: SocketAddr,
    server: SocketAddr,
) -> Result<()> {
    let mut cookie = 0_u64;
    let mut size = size_of_val(&cookie) as libc::socklen_t;
    // SAFETY: the cookie output and its length are valid for the call.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_COOKIE,
            (&raw mut cookie).cast(),
            &mut size,
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        size as usize == size_of_val(&cookie) && cookie == connected(client, server)?.cookie,
        "connected descriptor does not match the TCP socket"
    );
    Ok(())
}

struct Query {
    address: SocketAddr,
    client: Option<SocketAddr>,
}

impl Query {
    fn family(&self) -> u8 {
        (if self.address.is_ipv4() {
            libc::AF_INET
        } else {
            libc::AF_INET6
        }) as u8
    }

    fn state(&self) -> u8 {
        if self.client.is_some() {
            TCP_ESTABLISHED
        } else {
            TCP_LISTEN
        }
    }

    // nlmsghdr followed by inet_diag_req_v2 and its inline inet_diag_sockid.
    fn request(&self) -> [u8; 72] {
        let mut bytes = [0; 72];
        let flags = libc::NLM_F_REQUEST
            | if self.client.is_none() {
                libc::NLM_F_DUMP
            } else {
                0
            };
        bytes[0..4].copy_from_slice(&72_u32.to_ne_bytes());
        bytes[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
        bytes[6..8].copy_from_slice(&(flags as u16).to_ne_bytes());
        bytes[8..12].copy_from_slice(&SEQUENCE.to_ne_bytes());
        bytes[16] = self.family();
        bytes[17] = libc::IPPROTO_TCP as u8;
        bytes[20..24].copy_from_slice(&(1_u32 << self.state()).to_ne_bytes());
        bytes[24..26].copy_from_slice(&self.address.port().to_be_bytes());
        if let Some(client) = self.client {
            bytes[26..28].copy_from_slice(&client.port().to_be_bytes());
            encode(self.address.ip(), &mut bytes[28..44]);
            encode(client.ip(), &mut bytes[44..60]);
        }
        bytes[64..72].fill(0xff); // INET_DIAG_NOCOOKIE
        bytes
    }

    fn execute(&self) -> Result<Option<Socket>> {
        let fd = send(&self.request()).context("cannot query Linux TCP socket identities")?;
        let mut buffer = [0; 16384];
        let mut found = None;
        loop {
            let len = receive(&fd, &mut buffer).context("incomplete Linux TCP inspection")?;
            if self.parse(&buffer[..len], &mut found)? {
                return Ok(found);
            }
        }
    }

    fn parse(&self, mut bytes: &[u8], found: &mut Option<Socket>) -> Result<bool> {
        while !bytes.is_empty() {
            ensure!(bytes.len() >= 16, "short netlink header");
            let len = number(bytes, 0) as usize;
            ensure!(
                len >= 16 && len <= bytes.len() && len.next_multiple_of(4) <= bytes.len(),
                "incomplete netlink record"
            );
            let kind = u16::from_ne_bytes([bytes[4], bytes[5]]);
            let flags = u16::from_ne_bytes([bytes[6], bytes[7]]);
            ensure!(
                number(bytes, 8) == SEQUENCE && flags & libc::NLM_F_DUMP_INTR as u16 == 0,
                "inconsistent Linux TCP inspection"
            );
            let body = &bytes[16..len];
            bytes = &bytes[len.next_multiple_of(4)..];
            match kind {
                ERROR | DONE => {
                    ensure!(body.len() >= 4, "missing netlink result");
                    let rc = number(body, 0) as i32;
                    if rc < 0 {
                        return Err(io::Error::from_raw_os_error(rc.saturating_neg()).into());
                    }
                    ensure!(
                        rc == 0 && kind == DONE && bytes.is_empty() && self.client.is_none(),
                        "unexpected netlink result"
                    );
                    return Ok(true);
                }
                SOCK_DIAG_BY_FAMILY => {
                    let socket = self.parse_socket(body)?;
                    ensure!(
                        found.is_none(),
                        "multiple TCP sockets on {}, disable port reuse",
                        socket.address
                    );
                    *found = Some(socket);
                    if self.client.is_some() {
                        ensure!(bytes.is_empty(), "ambiguous connected TCP socket");
                        return Ok(true);
                    }
                }
                _ => bail!("unexpected message in Linux TCP inspection"),
            }
        }
        Ok(false)
    }

    fn parse_socket(&self, body: &[u8]) -> Result<Socket> {
        ensure!(
            body.len() >= 72 && body[0] == self.family() && body[1] == self.state(),
            "unexpected TCP socket family or state"
        );
        let address = SocketAddr::new(
            decode(self.address, &body[8..24]),
            u16::from_be_bytes([body[4], body[5]]),
        );
        ensure!(
            address.port() == self.address.port(),
            "unexpected TCP listener port"
        );
        if let Some(client) = self.client {
            ensure!(
                address == self.address
                    && client.ip() == decode(client, &body[24..40])
                    && client.port() == u16::from_be_bytes([body[6], body[7]]),
                "connected backend addresses changed"
            );
        } else {
            ensure!(
                matches!(
                    address.ip(),
                    IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
                        | IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
                ),
                "unsafe listener at {address}, bind every declared TCP port to 127.0.0.1 or ::1"
            );
        }
        // inet_diag_sockid carries low and high words in that order.
        let cookie = u64::from(number(body, 44)) | (u64::from(number(body, 48)) << 32);
        ensure!(
            cookie != 0 && cookie != u64::MAX,
            "missing TCP socket identity"
        );
        Ok(Socket {
            address,
            cookie,
            inode: number(body, 68),
            uid: number(body, 64),
        })
    }
}

fn number(bytes: &[u8], offset: usize) -> u32 {
    u32::from_ne_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("checked record size"),
    )
}

fn encode(ip: IpAddr, bytes: &mut [u8]) {
    match ip {
        IpAddr::V4(ip) => bytes[..4].copy_from_slice(&ip.octets()),
        IpAddr::V6(ip) => bytes.copy_from_slice(&ip.octets()),
    }
}

fn decode(family: SocketAddr, bytes: &[u8]) -> IpAddr {
    if family.is_ipv4() {
        IpAddr::from(<[u8; 4]>::try_from(&bytes[..4]).expect("IPv4"))
    } else {
        IpAddr::from(<[u8; 16]>::try_from(bytes).expect("IPv6"))
    }
}

fn send(request: &[u8]) -> io::Result<OwnedFd> {
    // SAFETY: no pointer arguments. CLOEXEC prevents leaking the descriptor.
    let raw = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            libc::NETLINK_SOCK_DIAG,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: socket returned a fresh descriptor which we now own.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let limit = libc::timeval {
        tv_sec: 0,
        tv_usec: 250_000,
    };
    // SAFETY: limit has the expected type and remains valid for the call.
    if unsafe {
        libc::setsockopt(
            raw,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const limit).cast(),
            size_of_val(&limit) as _,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the request is fully initialized and borrowed for the syscall.
    let sent = unsafe { libc::send(raw, request.as_ptr().cast(), request.len(), 0) };
    if sent < 0 {
        return Err(io::Error::last_os_error());
    }
    if sent as usize != request.len() {
        return Err(io::Error::other("short socket diagnostic request"));
    }
    Ok(fd)
}

fn receive(fd: &OwnedFd, buffer: &mut [u8]) -> Result<usize> {
    // SAFETY: zero initializes an integer-only sockaddr_nl and its padding.
    let mut peer: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    let mut size = size_of_val(&peer) as libc::socklen_t;
    // SAFETY: the peer and data buffers have the stated sizes. MSG_TRUNC
    // returns the full datagram size, checked before slicing the buffer.
    let n = unsafe {
        libc::recvfrom(
            fd.as_raw_fd(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            libc::MSG_TRUNC,
            (&raw mut peer).cast(),
            &mut size,
        )
    };
    if n < 0 {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        n > 0 && n as usize <= buffer.len(),
        "truncated TCP diagnostics"
    );
    ensure!(
        size as usize == size_of_val(&peer)
            && peer.nl_family as i32 == libc::AF_NETLINK
            && peer.nl_pid == 0
            && peer.nl_groups == 0,
        "unexpected netlink sender"
    );
    Ok(n as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> (Query, [u8; 88]) {
        let address = SocketAddr::from(([127, 0, 0, 1], 23571));
        let query = Query {
            address,
            client: None,
        };
        let mut message = [0; 88];
        message[0..4].copy_from_slice(&88_u32.to_ne_bytes());
        message[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
        message[8..12].copy_from_slice(&SEQUENCE.to_ne_bytes());
        message[16] = libc::AF_INET as u8;
        message[17] = TCP_LISTEN;
        message[20..22].copy_from_slice(&address.port().to_be_bytes());
        encode(address.ip(), &mut message[24..40]);
        message[60..64].copy_from_slice(&42_u32.to_ne_bytes());
        message[84..88].copy_from_slice(&123_u32.to_ne_bytes());
        (query, message)
    }

    #[test]
    fn refuse_short_interrupted_or_duplicate_linux_socket_records() {
        let (query, mut message) = message();
        for len in 1..message.len() {
            assert!(query.parse(&message[..len], &mut None).is_err());
        }
        let mut result = None;
        assert!(!query.parse(&message, &mut result).unwrap());
        assert_eq!(result.as_ref().unwrap().inode, 123);
        assert!(query.parse(&message, &mut result).is_err());
        message[6..8].copy_from_slice(&(libc::NLM_F_DUMP_INTR as u16).to_ne_bytes());
        assert!(query.parse(&message, &mut None).is_err());
    }

    #[test]
    fn refuse_another_address_or_an_unidentified_listener() {
        let (query, mut message) = message();
        message[60..68].fill(0);
        assert!(query.parse(&message, &mut None).is_err());
        message[60] = 1;
        for ip in [[127, 0, 0, 2], [0; 4], [192, 0, 2, 20]] {
            message[24..28].copy_from_slice(&ip);
            assert!(query.parse(&message, &mut None).is_err());
        }
    }
}
