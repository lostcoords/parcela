//! Private authenticated Unix channels. A successful connect is never proof
//! of identity. Check the OS principal before writing the first frame.
use super::startup::Startup;
use super::{
    edge::protocol::Open,
    policy::{Account, Machine},
};
use crate::ingress::{Channel, LocalConnection, LocalRequest};
use anyhow::{Context, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    time::timeout,
};

// v12 binds a dedicated, reusable proof channel to one local relay.
// A later request carries only a timestamp, never a new target.
pub const VERSION: u32 = 12;
pub const RELEASE: &str = concat!(env!("CARGO_PKG_VERSION"), "-native.8");
const LIMIT: usize = 256 * 1024;

pub fn uid() -> u32 {
    // SAFETY: geteuid takes no arguments.
    unsafe { libc::geteuid() }
}

pub fn role(machine: &Machine, expected: u32) -> Result<()> {
    // SAFETY: the kernel identity queries have no arguments.
    let exact_role = unsafe {
        libc::getuid() == expected && libc::getgid() == expected && libc::getegid() == expected
    };
    let registered = [machine.edge_uid, machine.issuer_uid].contains(&expected);
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    let registered = registered
        || machine
            .review()
            .is_some_and(|review| review.uid == expected);
    if !(expected != 0 && expected == uid() && exact_role && registered) {
        return Err(anyhow::anyhow!("wrong_service_identity").context(Startup::IDENTITY));
    }
    super::policy::require_installed_executable().context(Startup::IMAGE)?;
    #[cfg(target_os = "macos")]
    {
        let mut groups = [0; 16];
        // SAFETY: the initialized buffer holds the requested number of gids.
        let count = unsafe { libc::getgroups(groups.len() as i32, groups.as_mut_ptr()) };
        let groups = groups.get(..count as usize).context(Startup::GROUPS)?;
        super::install::verify_roles(machine, expected, groups)?;
    }
    Ok(())
}

pub fn account() -> Result<Account> {
    let policy = super::policy::Machine::load()?;
    let account = policy.account(uid())?.clone();
    account.proof()?;
    #[cfg(target_os = "macos")]
    {
        account.verify_container(&account.runtime_root(), policy.edge_uid)?;
        account.verify_container(&account.approvals_root(), policy.issuer_uid)?;
    }
    Ok(account)
}

/// Called with an exclusive role lock, in a runtime directory owned by
/// that role. Never unlink a foreign inode or take over a listening socket.
pub async fn bind(path: &Path, mode: u32) -> Result<UnixListener> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.file_type().is_socket() && meta.uid() == uid() && meta.nlink() == 1,
                "unsafe_socket"
            );
            // An inherited close-on-exec copy can outlive the role lock
            // momentarily. Wait for its disconnect, then require a fresh
            // ECONNREFUSED on the same inode. Never block on a full backlog.
            timeout(Duration::from_millis(250), require_stale(path))
                .await
                .context("occupied_socket")??;
            let current = fs::symlink_metadata(path)?;
            ensure!(
                current.dev() == meta.dev()
                    && current.ino() == meta.ino()
                    && current.file_type().is_socket()
                    && current.uid() == uid()
                    && current.nlink() == 1,
                "socket_changed"
            );
            fs::remove_file(path)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(listener)
}

async fn require_stale(path: &Path) -> Result<()> {
    for attempt in 0..2 {
        match UnixStream::connect(path).await {
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => return Ok(()),
            Ok(mut stream) if attempt == 0 => match stream.read_u8().await {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                    ) => {}
                _ => break,
            },
            _ => break,
        }
    }
    anyhow::bail!("occupied_socket")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peer {
    pub uid: u32,
    pub pid: i32,
    #[cfg(target_os = "macos")]
    version: i32,
}

pub fn peer(stream: &UnixStream) -> Result<Peer> {
    let cred = stream.peer_cred()?;
    let pid = cred
        .pid()
        .filter(|pid| *pid > 0)
        .context("missing_peer_pid")?;
    let uid = cred.uid();
    #[cfg(target_os = "macos")]
    let version = {
        use std::os::fd::AsRawFd;
        unsafe extern "C" {
            fn parcela_peer_version(fd: i32, uid: u32, pid: i32, version: *mut i32) -> i32;
        }
        let mut version = 0;
        // SAFETY: the descriptor and writable integer remain live for the call.
        ensure!(
            unsafe { parcela_peer_version(stream.as_raw_fd(), uid, pid, &mut version) } == 0,
            "invalid_peer_identity"
        );
        version
    };
    Ok(Peer {
        uid,
        pid,
        #[cfg(target_os = "macos")]
        version,
    })
}

pub fn check(stream: &UnixStream, expected: u32) -> Result<()> {
    ensure!(peer(stream)?.uid == expected, "wrong_peer");
    Ok(())
}

pub async fn connect(path: &Path, expected: u32) -> Result<UnixStream> {
    let stream = timeout(Duration::from_secs(1), UnixStream::connect(path))
        .await
        .context("connect_timeout")??;
    check(&stream, expected)?;
    Ok(stream)
}

/// One immutable publication. A check channel belongs exclusively to its
/// HTTP relay. Neither timestamps nor proofs enter the HTTP byte stream.
pub(super) struct Data {
    pub socket: PathBuf,
    pub peer: Peer,
    pub proof: uuid::Uuid,
    pub open: Open,
}

impl Data {
    pub async fn connect(
        &self,
        local: Option<LocalRequest>,
        control: Option<Channel>,
    ) -> io::Result<Channel> {
        timeout(Duration::from_secs(2), self.exchange(local, control))
            .await
            .map_err(io::Error::other)?
            .map_err(io::Error::other)
    }

    async fn exchange(
        &self,
        local: Option<LocalRequest>,
        control: Option<Channel>,
    ) -> Result<Channel> {
        let mut stream: Channel = if let Some(mut stream) = control {
            let Some(LocalRequest {
                started,
                connection: LocalConnection::Check(_),
            }) = local
            else {
                anyhow::bail!("unexpected_check_channel");
            };
            stream.write_u64(started.as_nanos().try_into()?).await?;
            stream
        } else {
            let mut stream = timeout(Duration::from_secs(1), UnixStream::connect(&self.socket))
                .await
                .context("connect_timeout")??;
            ensure!(peer(&stream)? == self.peer, "agent_replaced");
            send(&mut stream, &Open { local, ..self.open }).await?;
            Box::new(stream)
        };
        let mut reply = [0; 16];
        stream.read_exact(&mut reply).await?;
        ensure!(reply == *self.proof.as_bytes(), "binding_changed");
        Ok(stream)
    }
}

// Queue header and payload in a single write. A separate length write
// can wake the receiver before any JSON is available.
fn frame(value: &impl Serialize) -> Result<Option<Vec<u8>>> {
    let mut bytes = Vec::with_capacity(512);
    bytes.extend_from_slice(&[0; 4]);
    serde_json::to_writer(&mut bytes, value)?;
    let length = bytes.len() - 4;
    if length > LIMIT {
        return Ok(None);
    }
    bytes[..4].copy_from_slice(&(length as u32).to_be_bytes());
    Ok(Some(bytes))
}

pub async fn send(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    value: &impl Serialize,
) -> Result<()> {
    let encoded = frame(value)?.context("oversized_frame")?;
    stream.write_all(&encoded).await?;
    Ok(())
}

/// A large, valid request must receive an actionable error instead of EOF.
pub(super) async fn respond(
    stream: &mut UnixStream,
    answer: Result<serde_json::Value, String>,
) -> Result<()> {
    if let Some(bytes) = frame(&answer)? {
        stream.write_all(&bytes).await?;
        return Ok(());
    }
    let smaller: Result<(), &str> =
        Err("response_too_large: select a workspace or a single service");
    send(stream, &smaller).await
}

pub async fn read<T: DeserializeOwned>(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
) -> Result<T> {
    let length = stream.read_u32().await? as usize;
    ensure!((1..=LIMIT).contains(&length), "invalid_frame");
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub fn stamp() -> Result<u64> {
    Ok(u64::try_from(crate::ingress::elapsed()?.as_millis())?)
}

pub fn fresh(stamp: u64) -> bool {
    self::stamp().is_ok_and(|now| now >= stamp && now - stamp <= 1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn authenticated_bounded_frames_and_unowned_paths() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("ctl");
        fs::write(&path, "untouched")?;
        assert!(bind(&path, 0o600).await.is_err());
        assert_eq!(fs::read_to_string(&path)?, "untouched");
        fs::remove_file(&path)?;
        let listener = bind(&path, 0o600).await?;
        assert!(connect(&path, uid() + 1).await.is_err());
        drop(listener.accept().await?);
        let mut cli = connect(&path, uid()).await?;
        let (mut handler, _) = listener.accept().await?;
        check(&handler, uid())?;
        send(&mut cli, &42u32).await?;
        assert_eq!(read::<u32>(&mut handler).await?, 42);
        cli.write_u32(u32::MAX).await?;
        assert!(read::<String>(&mut handler).await.is_err());
        drop(handler);
        drop(cli);
        drop(listener);
        let _recovered = bind(&path, 0o600).await?;
        Ok(())
    }

    #[tokio::test]
    async fn repeated_checks_keep_their_relay_and_require_a_fresh_reply() -> Result<()> {
        use crate::machine::edge::protocol::Session;
        use uuid::Uuid;

        let home = tempfile::tempdir()?;
        let path = home.path().join("d");
        let listener = UnixListener::bind(&path)?;
        let (client, accepted) = tokio::try_join!(UnixStream::connect(&path), listener.accept())?;
        let proof = Uuid::new_v4();
        let id = Uuid::new_v4();
        let data = Data {
            socket: path,
            peer: peer(&client)?,
            proof,
            open: Open {
                local: None,
                run: Uuid::new_v4(),
                generation: 9,
                protocol: VERSION,
                session: Session {
                    epoch: Uuid::new_v4(),
                    id: Uuid::new_v4(),
                },
                handle: Uuid::new_v4(),
            },
        };
        drop((client, accepted));
        let check = |n| {
            Some(LocalRequest {
                started: Duration::from_nanos(n),
                connection: LocalConnection::Check(id),
            })
        };
        let serve = async {
            let (mut stream, _) = listener.accept().await?;
            drop(listener);
            let open = read::<Open>(&mut stream).await?;
            assert_eq!(open.handle, data.open.handle);
            assert!(
                matches!(open.local.unwrap().connection, LocalConnection::Check(first) if first == id)
            );
            stream.write_all(proof.as_bytes()).await?;
            assert_eq!(stream.read_u64().await?, 102);
            stream.write_all(proof.as_bytes()).await?;
            assert_eq!(stream.read_u64().await?, 103);
            stream.write_all(Uuid::nil().as_bytes()).await?;
            Ok::<_, anyhow::Error>(())
        };
        let exercise = async {
            let control = data.connect(check(101), None).await?;
            let control = data.connect(check(102), Some(control)).await?;
            assert!(data.connect(check(103), Some(control)).await.is_err());
            let (stream, _other) = UnixStream::pair()?;
            assert!(data.connect(None, Some(Box::new(stream))).await.is_err());
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(serve, exercise)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn a_lingering_copy_must_close_before_socket_recovery() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("ctl");
        let listener = std::os::unix::net::UnixListener::bind(&path)?;
        let copy = listener.try_clone()?;
        drop(listener);
        let inode = fs::symlink_metadata(&path)?.ino();
        let err = bind(&path, 0o600).await.unwrap_err();
        assert!(err.to_string().contains("occupied_socket"));
        assert_eq!(fs::symlink_metadata(&path)?.ino(), inode);
        let recover = bind(&path, 0o600);
        let end_copy = async {
            tokio::time::sleep(Duration::from_millis(15)).await;
            drop(copy);
        };
        let (next, ()) = tokio::join!(recover, end_copy);
        let _next = next?;
        Ok(())
    }

    #[tokio::test]
    async fn kernel_identifies_both_ends_across_processes() -> Result<()> {
        const SOCKET: &str = "PARCELA_TEST_PEER_SOCKET";
        if let Some(path) = std::env::var_os(SOCKET) {
            let mut client = connect(Path::new(&path), uid()).await?;
            let identity = peer(&client)?;
            send(&mut client, &identity.pid).await?;
            // Darwin drops the peer audit token once the sender closes.
            // Keep both endpoints alive through the parent's comparison.
            ensure!(
                read::<bool>(&mut client).await?,
                "missing parent acknowledgment"
            );
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let socket = root.path().join("peer");
        let listener = bind(&socket, 0o600).await?;
        let mut child = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "machine::ipc::tests::kernel_identifies_both_ends_across_processes",
            ])
            .env_clear()
            .env(SOCKET, &socket)
            .stdout(std::process::Stdio::null())
            .spawn()?;
        let result = timeout(Duration::from_secs(5), async {
            let (mut conn, _) = listener.accept().await?;
            let identity = peer(&conn)?;
            let parent = read::<i32>(&mut conn).await?;
            send(&mut conn, &true).await?;
            Ok::<_, anyhow::Error>((identity, parent))
        })
        .await;
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait()?;
        let (identity, parent) = result??;
        assert!(status.success());
        assert_eq!(identity.uid, uid());
        assert_eq!(u32::try_from(identity.pid)?, child.id());
        assert_eq!(u32::try_from(parent)?, std::process::id());
        Ok(())
    }
}
