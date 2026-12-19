//! TLS pass-through. Inspect just enough of the handshake to select a UID.
//! The TLS endpoint validates the full SNI and request authority separately.
use super::linux::{self, Map};
use anyhow::{Context, Result, ensure};
use rustls::server::Acceptor;
use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    os::{
        fd::{AsFd, AsRawFd},
        unix::net::UnixStream,
    },
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const LIMIT: usize = 64 * 1024;
const HANDSHAKE: Duration = Duration::from_secs(5);

/// Preserve every byte read, including anything pipelined with the handshake.
fn hello(client: &mut TcpStream, deadline: Instant) -> Result<(String, Vec<u8>)> {
    let mut parser = Acceptor::default();
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    while bytes.len() < LIMIT {
        client.set_read_timeout(Some(
            deadline
                .checked_duration_since(Instant::now())
                .context("handshake timeout")?,
        ))?;
        let room = chunk.len().min(LIMIT - bytes.len());
        let n = client.read(&mut chunk[..room])?;
        ensure!(n > 0 && Instant::now() < deadline, "incomplete ClientHello");
        bytes.extend_from_slice(&chunk[..n]);
        let mut input = &chunk[..n];
        while !input.is_empty() {
            ensure!(parser.read_tls(&mut input)? > 0, "invalid handshake");
            if let Some(accepted) = parser.accept().map_err(|(err, _)| err)? {
                let name = accepted
                    .client_hello()
                    .server_name()
                    .context("SNI required")?
                    .to_ascii_lowercase();
                client.set_read_timeout(None)?;
                return Ok((name, bytes));
            }
        }
    }
    anyhow::bail!("oversize ClientHello")
}

fn destination(map: &Map, host: &str) -> Result<u32> {
    let label = host.strip_suffix(".local").context("unexpected domain")?;
    ensure!(
        label.len() <= 63
            && label
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "invalid LAN label"
    );
    let (_, alias) = label.rsplit_once('-').context("account suffix required")?;
    map.accounts
        .iter()
        .find(|a| a.alias == alias)
        .map(|a| a.uid)
        .context("unregistered LAN alias")
}

fn verify_peer(socket: &UnixStream, uid: u32) -> Result<()> {
    let mut peer = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: peer is writable, len is its size and socket remains open.
    let result = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut peer as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    ensure!(
        result == 0 && len as usize == size_of::<libc::ucred>() && peer.uid == uid,
        "unexpected LAN socket owner"
    );
    Ok(())
}

fn forward(mut client: TcpStream, mut server: UnixStream, bytes: Vec<u8>) -> Result<()> {
    server.write_all(&bytes)?;
    let mut from_client = client.try_clone()?;
    let mut to_server = server.try_clone()?;
    let upstream = thread::Builder::new().spawn(move || {
        let _ = io::copy(&mut from_client, &mut to_server);
        let _ = to_server.shutdown(Shutdown::Write);
    })?;
    let _ = io::copy(&mut server, &mut client);
    let _ = client.shutdown(Shutdown::Both);
    let _ = server.shutdown(Shutdown::Both);
    let _ = upstream.join();
    Ok(())
}

// Separate bounds for unauthenticated handshakes and open streams.
struct Permit(Arc<AtomicUsize>);
impl Permit {
    fn take(count: &Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        // Only the accept loop takes permits. Workers can only release them.
        if count.fetch_add(1, Ordering::Relaxed) >= limit {
            count.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        Some(Self(Arc::clone(count)))
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn handle(mut client: TcpStream, map: Arc<Map>, pending: Permit, deadline: Instant) -> Result<()> {
    let (host, bytes) = hello(&mut client, deadline)?;
    drop(pending);
    let uid = destination(&map, &host)?;
    linux::check_socket(uid)?;
    let server = UnixStream::connect(linux::target(uid))?;
    verify_peer(&server, uid)?;
    forward(client, server, bytes)
}

pub fn run() -> Result<()> {
    // SAFETY: geteuid has no preconditions.
    ensure!(
        unsafe { libc::geteuid() } != 0,
        "shared LAN relay refuses to run as root"
    );
    let map = Arc::new(Map::installed()?);
    // systemd passes the activated listener on stdin. Only use a duplicate.
    let listener = TcpListener::from(io::stdin().as_fd().try_clone_to_owned()?);
    ensure!(
        listener.local_addr()? == (map.address, 443).into(),
        "unexpected LAN socket"
    );
    let pending = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    for next in listener.incoming() {
        let client = next?;
        let deadline = Instant::now() + HANDSHAKE;
        if map.active().is_err() {
            continue;
        }
        let Some(handshake) = Permit::take(&pending, 128) else {
            continue;
        };
        let Some(connection) = Permit::take(&active, 256) else {
            continue;
        };
        let config = Arc::clone(&map);
        thread::Builder::new().spawn(move || {
            let _lifetime = connection;
            let _ = handle(client, config, handshake, deadline);
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{ClientConfig, ClientConnection, RootCertStore, pki_types::ServerName};

    fn make_client(host: &'static str) -> Vec<u8> {
        // Generate only a test ClientHello. Production never negotiates TLS here.
        #[allow(
            deprecated,
            reason = "ring lacks post-quantum support, unused in this test"
        )]
        let provider = rustls::crypto::ring::default_provider();
        let tls = ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(RootCertStore::empty())
            .with_no_client_auth();
        let mut conn =
            ClientConnection::new(Arc::new(tls), ServerName::try_from(host).unwrap()).unwrap();
        let mut bytes = vec![];
        conn.write_tls(&mut bytes).unwrap();
        bytes
    }

    fn read(bytes: &[u8], timeout: Duration) -> Result<(String, Vec<u8>)> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let mut client = TcpStream::connect(listener.local_addr()?)?;
        client.write_all(bytes)?;
        client.shutdown(Shutdown::Write)?;
        hello(&mut listener.accept()?.0, Instant::now() + timeout)
    }

    #[test]
    fn fragments_are_forwarded_verbatim() {
        let tls = make_client("shop-alice.local");
        let mut bytes = vec![];
        for record in tls[5..].chunks(39) {
            bytes.extend_from_slice(&tls[..3]);
            bytes.extend_from_slice(&(record.len() as u16).to_be_bytes());
            bytes.extend_from_slice(record);
        }
        let (host, forwarded) = read(&bytes, HANDSHAKE).unwrap();
        assert_eq!(host, "shop-alice.local");
        assert_eq!(bytes, forwarded);
    }

    #[test]
    fn reject_incomplete_missing_sni_timeout_and_non_tls() {
        assert!(read(b"GET / HTTP/1.1\r\n", HANDSHAKE).is_err());
        assert!(read(&make_client("127.0.0.1"), HANDSHAKE).is_err());
        let tls = make_client("shop-alice.local");
        assert!(read(&tls[..tls.len() - 1], HANDSHAKE).is_err());
        assert!(read(&tls, Duration::ZERO).is_err());
        let count = Arc::new(AtomicUsize::new(0));
        let slot = Permit::take(&count, 1).unwrap();
        assert!(Permit::take(&count, 1).is_none());
        assert_eq!(count.load(Ordering::Relaxed), 1);
        drop(slot);
        assert!(Permit::take(&count, 1).is_some());
        assert_eq!(count.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn only_final_account_token_selects_destination() {
        let map:Map=serde_json::from_str(r#"{"version":1,"address":"192.168.5.9","interface":"eth0","accounts":[{"uid":1000,"alias":"alice"},{"uid":1001,"alias":"bob"}]}"#).unwrap();
        assert_eq!(
            destination(&map, "api-gallery-shop-alice.local").unwrap(),
            1000
        );
        assert_eq!(destination(&map, "shop-alice-bob.local").unwrap(), 1001);
        for name in [
            "shop-alice.localhost",
            "shop-unknown.local",
            "shop.api-alice.local",
            "alice.local",
            "-alice.local",
        ] {
            assert!(destination(&map, name).is_err(), "{name}");
        }
    }

    #[test]
    fn unexpected_uid_refused_before_writing() {
        let (left, mut right) = UnixStream::pair().unwrap();
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        verify_peer(&left, uid).unwrap();
        assert!(verify_peer(&left, uid ^ 1).is_err());
        drop(left);
        assert_eq!(right.read(&mut [0]).unwrap(), 0);
    }
}
