//! Match the XNU TCP table to real descriptors. The table sees conflicting
//! listeners system-wide. Only libproc can prove acceptance by a worker.
use anyhow::{Context, Result, bail, ensure};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc, LazyLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[repr(C)]
#[derive(Default, Debug, Clone, Copy, Eq, PartialEq)]
struct Raw {
    generation: u64,
    family: i32,
    local: [u8; 16],
    remote: [u8; 16],
    port: u16,
    peer: u16,
    versions: u8,
    listening: u8,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Entry {
    socket: Raw,
    uid: u32,
    reuse: u32,
}

unsafe extern "C" {
    fn parcela_tcp_records(
        bytes: *const u8,
        size: usize,
        port: u16,
        peer: u16,
        out: *mut Entry,
        capacity: usize,
    ) -> i32;
    fn parcela_fd_socket(pid: i32, fd: i32, out: *mut Raw) -> i32;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::process::verified) struct Socket {
    pub address: SocketAddr,
    pub cookie: u64,
    raw: Raw,
}

impl Socket {
    fn new(
        Entry {
            socket: raw, uid, ..
        }: Entry,
    ) -> Result<Self> {
        let address = SocketAddr::new(raw.ip(raw.local)?, raw.port);
        ensure!(
            matches!(
                address.ip(),
                IpAddr::V4(Ipv4Addr::LOCALHOST) | IpAddr::V6(Ipv6Addr::LOCALHOST)
            ) && raw.versions == if address.is_ipv4() { 1 } else { 2 },
            "unsafe listener at {address}, bind every declared TCP port to 127.0.0.1 or ::1"
        );
        ensure!(
            raw.generation != 0,
            "missing TCP socket identity at {address}"
        );
        // SAFETY: geteuid takes no arguments.
        ensure!(
            uid == unsafe { libc::geteuid() },
            "TCP socket at {address} belongs to another account"
        );
        Ok(Self {
            address,
            cookie: raw.generation,
            raw,
        })
    }

    pub fn matches(&self, pid: u32, fd: i32) -> Result<bool> {
        let mut raw = Raw::default();
        // SAFETY: the SDK adapter writes one initialized Raw on success.
        let n = unsafe { parcela_fd_socket(pid as i32, fd, &mut raw) };
        if n < 0 {
            return Err(io::Error::from_raw_os_error(-n))
                .context("cannot inspect macOS TCP descriptor");
        }
        Ok(n == 1 && raw == self.raw)
    }
}

impl Raw {
    fn ip(self, bytes: [u8; 16]) -> Result<IpAddr> {
        // Both inpcb and in_sockinfo store IPv4 in the last four bytes.
        match self.family {
            libc::AF_INET => Ok(IpAddr::from(<[u8; 4]>::try_from(&bytes[12..]).unwrap())),
            libc::AF_INET6 => Ok(IpAddr::from(bytes)),
            _ => bail!("unknown TCP socket family"),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub listeners: Vec<Socket>,
    pub client: Option<Socket>,
    pub accepted: Option<Socket>,
}

impl Snapshot {
    pub fn read(port: u16, connection: Option<(SocketAddr, SocketAddr)>) -> Result<Self> {
        Self::from_table(port, connection, None)
    }

    fn from_table(
        port: u16,
        connection: Option<(SocketAddr, SocketAddr)>,
        first: Option<Table>,
    ) -> Result<Self> {
        let peer = connection.map_or(0, |(_, client)| client.port());
        let mut result = Self::default();
        for entry in records::<8>(port, peer, first)? {
            let socket = Socket::new(entry)?;
            let raw = entry.socket;
            let local = socket.address;
            if raw.listening != 0 {
                ensure!(
                    raw.port == port && raw.peer == 0,
                    "invalid TCP listener at {local}"
                );
                ensure!(
                    result.listeners.iter().all(|s| s.address != local),
                    "multiple TCP sockets on {local}, disable port reuse"
                );
                result.listeners.push(socket);
            } else {
                let (server, client) = connection.context("unexpected established socket")?;
                let remote = SocketAddr::new(raw.ip(raw.remote)?, raw.peer);
                let slot = if local == client && remote == server {
                    &mut result.client
                } else if local == server && remote == client {
                    &mut result.accepted
                } else {
                    bail!("ambiguous TCP connection at {server}");
                };
                ensure!(
                    slot.replace(socket).is_none(),
                    "multiple TCP sockets on {local}"
                );
            }
        }
        result.listeners.sort_by_key(|s| s.address.is_ipv6());
        Ok(result)
    }
}

/// The installer needs to see other users, other interfaces and idle
/// launchd sockets. Use the same bounded, stable kernel snapshot as the
/// supervisor, before applying the per-role ownership rules.
#[derive(Clone, Copy)]
pub(crate) struct ListeningSocket {
    pub address: SocketAddr,
    pub uid: u32,
    pub reusable: bool,
}

pub(crate) fn darwin_listeners(port: u16) -> Result<Vec<ListeningSocket>> {
    records::<128>(port, 0, None)?
        .into_iter()
        .map(|entry| {
            let raw = entry.socket;
            ensure!(
                raw.port == port && raw.peer == 0 && raw.listening != 0 && raw.generation != 0,
                "unrecognized Darwin listener"
            );
            let address = SocketAddr::new(raw.ip(raw.local)?, port);
            Ok(ListeningSocket {
                address,
                uid: entry.uid,
                reusable: entry.reuse != 0,
            })
        })
        .collect()
}

// All ports come from the same kernel table. Only the sysctl copy is
// shared. Each caller independently parses its own port and checks its
// own process group. No table survives in the batch after its readers exit.
type Table = Arc<Result<Option<Vec<u8>>>>;
static TABLE: LazyLock<crate::process::ScanBatch<Table>> = LazyLock::new(Default::default);

fn read_table() -> Result<Option<Vec<u8>>> {
    let fetch = |ptr, size: &mut usize| {
        // SAFETY: a null pointer queries the size. For a read, the caller
        // supplies a buffer of exactly *size bytes. No kernel writes.
        unsafe {
            libc::sysctlbyname(
                c"net.inet.tcp.pcblist64".as_ptr(),
                ptr,
                size,
                std::ptr::null_mut(),
                0,
            )
        }
    };
    // Keep only a size hint. Every batch still obtains a fresh kernel
    // snapshot. A successful read is authoritative about its byte count.
    static CAPACITY: AtomicUsize = AtomicUsize::new(0);
    let mut capacity = CAPACITY.load(Ordering::Relaxed);
    for _ in 0..2 {
        if capacity == 0 {
            if fetch(std::ptr::null_mut(), &mut capacity) != 0 {
                return Err(io::Error::last_os_error()).context("macOS TCP inspection unavailable");
            }
            capacity = padded(capacity)?;
        }
        let mut bytes = Vec::<u8>::with_capacity(capacity);
        let mut size = capacity;
        if fetch(bytes.spare_capacity_mut().as_mut_ptr().cast(), &mut size) == 0 {
            ensure!(size <= capacity, "truncated macOS TCP table");
            CAPACITY.store(padded(size)?, Ordering::Relaxed);
            // SAFETY: on success sysctl copies exactly the returned byte
            // count into the supplied capacity. Failed reads are discarded.
            unsafe { bytes.set_len(size) };
            return Ok(Some(bytes));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ENOMEM) {
            return Err(error).context("macOS TCP inspection failed");
        }
        // Growth is not a conflicting listener. Re-query the required
        // size immediately, still within the same bounded retry policy.
        capacity = 0;
        CAPACITY.store(0, Ordering::Relaxed);
    }
    Ok(None)
}

fn padded(size: usize) -> Result<usize> {
    const LIMIT: usize = 64 * 1024 * 1024;
    ensure!(
        (1..=LIMIT).contains(&size),
        "macOS TCP table outside inspection limits"
    );
    Ok((size + 32 * 1024).min(LIMIT))
}

// A renewal pulse knows its complete set of listeners before reading.
// Share only the first copy within that pulse. A transient record can
// retry independently without withholding the other ports' results.
pub(in crate::process::verified) fn revalidate(
    group: &[&super::super::VerifiedListener],
) -> Vec<bool> {
    let table = TABLE.read(|| Arc::new(read_table()));
    group
        .iter()
        .map(|listener| {
            Snapshot::from_table(listener.address().port(), None, Some(table.clone()))
                .and_then(|snapshot| listener.proof.check(&snapshot.listeners))
                .is_ok()
        })
        .collect()
}

fn records<const CAPACITY: usize>(
    port: u16,
    peer: u16,
    mut first: Option<Table>,
) -> Result<Vec<Entry>> {
    // A burst of concurrent connects can change the table several times
    // during copies. Give writers a chance to finish, then insist on a
    // complete, stable snapshot within a bounded part of the dial budget.
    let deadline = Instant::now() + Duration::from_millis(125);
    for attempt in 0..16 {
        if attempt != 0 {
            if Instant::now() >= deadline {
                break;
            }
            // A single generation change is common when a browser opens
            // a burst of connections. Try a fresh snapshot before sleeping.
            if attempt > 1 {
                std::thread::sleep(Duration::from_millis((attempt - 1).min(4)));
            }
        }
        let table = first
            .take()
            .unwrap_or_else(|| TABLE.read(|| Arc::new(read_table())));
        let Some(bytes) = table
            .as_ref()
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e:#}"))?
        else {
            continue;
        };
        // Two listeners and one established socket per direction. Allow
        // extra entries to diagnose duplicate or ambiguous bindings.
        let mut out = [Entry::default(); CAPACITY];
        // SAFETY: both slices have the advertised capacity for the call.
        let n = unsafe {
            parcela_tcp_records(
                bytes.as_ptr(),
                bytes.len(),
                port,
                peer,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        if n == -libc::EAGAIN {
            continue;
        }
        if n < 0 {
            return Err(io::Error::from_raw_os_error(-n))
                .context("incomplete or unsupported macOS TCP table");
        }
        return Ok(out[..n as usize].to_vec());
    }
    bail!("macOS TCP table changed repeatedly during verification")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocation_hint_is_bounded_even_after_a_large_snapshot() {
        const LIMIT: usize = 64 * 1024 * 1024;
        assert!(padded(0).is_err());
        assert!(padded(usize::MAX).is_err());
        assert_eq!(padded(LIMIT - 1).unwrap(), LIMIT);
        assert_eq!(padded(1024).unwrap(), 33 * 1024);
    }

    #[test]
    fn reject_wildcard_dual_stack_and_foreign_socket_records() {
        // Never create a host wildcard bind for a test.
        let mut entry = Entry {
            // SAFETY: geteuid takes no arguments.
            uid: unsafe { libc::geteuid() },
            reuse: 0,
            socket: Raw {
                family: libc::AF_INET,
                versions: 1,
                port: 23456,
                listening: 1,
                generation: 1,
                ..Raw::default()
            },
        };
        assert!(
            Socket::new(entry)
                .unwrap_err()
                .to_string()
                .contains("0.0.0.0:23456")
        );
        entry.socket.family = libc::AF_INET6;
        entry.socket.versions = 2;
        assert!(
            Socket::new(entry)
                .unwrap_err()
                .to_string()
                .contains("[::]:23456")
        );
        entry.socket.local = Ipv6Addr::LOCALHOST.octets();
        assert!(Socket::new(entry).is_ok());
        entry.socket.versions = 3;
        assert!(Socket::new(entry).is_err());
        entry.socket.versions = 2;
        entry.uid = entry.uid.wrapping_add(1);
        assert!(Socket::new(entry).is_err());
    }
}
