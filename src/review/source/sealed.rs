//! Populate a private non-executable memfd, seal it, and verify the bytes
//! through a separately opened read-only descriptor. The writable descriptor
//! never leaves this module.
use super::{Artifact, CHANGED, hex};
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, Permissions},
    io::Write,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{FileExt, MetadataExt, PermissionsExt},
    },
};

const SEALS: i32 = libc::F_SEAL_WRITE
    | libc::F_SEAL_SHRINK
    | libc::F_SEAL_GROW
    | libc::F_SEAL_SEAL
    | libc::F_SEAL_EXEC;

fn memory() -> Result<File> {
    // SAFETY: fixed NUL-terminated name, returned descriptor checked below.
    let fd = unsafe {
        libc::memfd_create(
            c"parcela-review".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING | libc::MFD_NOEXEC_SEAL,
        )
    };
    ensure!(fd >= 0, "sealed review storage unavailable");
    // SAFETY: memfd_create returned a new, owned descriptor.
    let file = unsafe { File::from_raw_fd(fd) };
    // Keep the sole writable handle private even while populating it.
    file.set_permissions(Permissions::from_mode(0o400))?;
    Ok(file)
}

fn chunks(file: &File, size: u64, mut use_chunk: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let mut block = [0; 64 * 1024];
    let mut offset = 0;
    while offset < size {
        let n = (size - offset).min(block.len() as u64) as usize;
        file.read_exact_at(&mut block[..n], offset)?;
        use_chunk(&block[..n])?;
        offset += n as u64;
    }
    Ok(())
}

fn finish(file: File, size: u64, hash: &str, active: impl Fn() -> Result<()>) -> Result<File> {
    let fd = file.as_raw_fd();
    // SAFETY: live descriptor and integer seal flags.
    ensure!(
        unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, SEALS) } == 0,
        "review seal unavailable"
    );
    let read = File::open(format!("/proc/self/fd/{fd}"))?;
    let original = file.metadata()?;
    let target = read.metadata()?;
    // SAFETY: F_GET_SEALS takes a valid descriptor, no other arguments.
    let seals = unsafe { libc::fcntl(read.as_raw_fd(), libc::F_GET_SEALS) };
    ensure!(
        seals >= 0
            && seals & SEALS == SEALS
            && (target.dev(), target.ino()) == (original.dev(), original.ino())
            && target.len() == size
            && target.mode() & 0o7777 == 0o400,
        CHANGED
    );
    drop(file);
    verify(&read, size, hash, active)?;
    Ok(read)
}

pub(super) fn verify(
    file: &File,
    size: u64,
    hash: &str,
    active: impl Fn() -> Result<()>,
) -> Result<()> {
    let metadata = file.metadata()?;
    ensure!(metadata.is_file() && metadata.len() == size, CHANGED);
    let mut digest = Sha256::new();
    chunks(file, size, |chunk| {
        active()?;
        digest.update(chunk);
        Ok(())
    })?;
    ensure!(
        file.metadata()?.len() == size && hex(&digest.finalize()) == hash,
        CHANGED
    );
    Ok(())
}

pub(super) fn image(
    source: &File,
    expected: &Artifact,
    active: impl Fn() -> Result<()>,
) -> Result<File> {
    let metadata = source.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() == expected.bytes,
        CHANGED
    );
    let mut output = memory()?;
    chunks(source, expected.bytes, |chunk| {
        active()?;
        output.write_all(chunk)?;
        Ok(())
    })?;
    ensure!(source.metadata()?.len() == expected.bytes, CHANGED);
    finish(output, expected.bytes, &expected.sha256, active)
}

pub(super) fn source(bytes: &[u8], hash: &str) -> Result<File> {
    let mut output = memory()?;
    output.write_all(bytes)?;
    finish(output, bytes.len() as u64, hash, || Ok(()))
}
