//! Private authenticated Unix channels. A successful connect is never proof
//! of identity. Check the OS principal before writing the first frame.
use super::policy::Account;
use anyhow::{Context, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::Path,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    time::timeout,
};

pub const VERSION: u32 = 1;
const LIMIT: usize = 256 * 1024;

pub fn uid() -> u32 {
    // SAFETY: geteuid takes no arguments.
    unsafe { libc::geteuid() }
}

pub fn role(expected: u32) -> Result<()> {
    ensure!(expected != 0 && expected == uid(), "wrong_service_identity");
    super::policy::require_installed_executable()?;
    Ok(())
}

pub fn account() -> Result<Account> {
    let policy = super::policy::Machine::load()?;
    let account = policy.account(uid())?.clone();
    account.proof()?;
    Ok(account)
}

/// Called with an exclusive role lock, in a runtime directory owned by
/// that role. Never unlink a foreign inode or take over a listening socket.
pub fn bind(path: &Path, mode: u32) -> Result<UnixListener> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.file_type().is_socket() && meta.uid() == uid() && meta.nlink() == 1,
                "unsafe_socket"
            );
            match std::os::unix::net::UnixStream::connect(path) {
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(path)?,
                _ => anyhow::bail!("occupied_socket"),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(listener)
}

pub fn check(peer: &UnixStream, expected: u32) -> Result<()> {
    ensure!(peer.peer_cred()?.uid() == expected, "wrong_peer");
    Ok(())
}

pub async fn connect(path: &Path, expected: u32) -> Result<UnixStream> {
    let stream = timeout(Duration::from_secs(1), UnixStream::connect(path))
        .await
        .context("connect_timeout")??;
    check(&stream, expected)?;
    Ok(stream)
}

pub async fn send(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    value: &impl Serialize,
) -> Result<()> {
    let encoded = serde_json::to_vec(value)?;
    ensure!(encoded.len() <= LIMIT, "oversized_frame");
    stream.write_u32(encoded.len() as u32).await?;
    stream.write_all(&encoded).await?;
    Ok(())
}

/// A large, valid request must receive an actionable error instead of EOF.
pub(super) async fn respond(
    stream: &mut UnixStream,
    answer: Result<serde_json::Value, String>,
) -> Result<()> {
    let encoded = serde_json::to_vec(&answer)?;
    if encoded.len() > LIMIT {
        let smaller: Result<(), &str> =
            Err("response_too_large: select a workspace or a single service");
        return send(stream, &smaller).await;
    }
    stream.write_u32(encoded.len() as u32).await?;
    stream.write_all(&encoded).await?;
    Ok(())
}

pub async fn read<T: DeserializeOwned>(stream: &mut UnixStream) -> Result<T> {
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
        assert!(bind(&path, 0o600).is_err());
        assert_eq!(fs::read_to_string(&path)?, "untouched");
        fs::remove_file(&path)?;
        let listener = bind(&path, 0o600)?;
        assert!(connect(&path, uid() + 1).await.is_err());
        drop(listener.accept().await?);
        let mut cli = connect(&path, uid()).await?;
        let (mut handler, _) = listener.accept().await?;
        check(&handler, uid())?;
        send(&mut cli, &42u32).await?;
        assert_eq!(read::<u32>(&mut handler).await?, 42);
        cli.write_u32(u32::MAX).await?;
        assert!(read::<String>(&mut handler).await.is_err());
        Ok(())
    }
}
