use anyhow::{Result, ensure};
use std::{
    fs::File,
    io::{self, Read},
    os::{fd::AsFd, unix::fs::MetadataExt},
};
use zeroize::Zeroizing;

// One LF-terminated or unterminated ASCII key. Reserve the entire bounded
// allocation up front so no growing buffer leaves an earlier copy behind.
pub(super) struct Key(Zeroizing<Vec<u8>>);

impl Key {
    pub(super) fn read(source: impl Read) -> Result<Self> {
        const PREFIX: &str = "tskey-auth-";
        const LIMIT: usize = PREFIX.len() + 512 + 2;
        let mut bytes = Zeroizing::new(Vec::with_capacity(LIMIT + 1));
        source.take(LIMIT as u64).read_to_end(&mut bytes)?;
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        ensure!(
            bytes
                .strip_prefix(PREFIX.as_bytes())
                .is_some_and(|tail| (16..=512).contains(&tail.len())
                    && tail
                        .iter()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))),
            "expected one single-use Tailscale auth key on protected stdin"
        );
        Ok(Self(bytes))
    }

    pub(super) fn text(&self) -> &str {
        std::str::from_utf8(&self.0).expect("validated ASCII auth key")
    }
}

fn protected(uid: u32, mode: u32, links: u64) -> bool {
    uid == 0
        && matches!(mode & 0o7777, 0o400 | 0o600)
        && links == 1
        && matches!(mode & libc::S_IFMT, libc::S_IFREG | libc::S_IFIFO)
}

pub(super) fn protected_input() -> Result<Key> {
    // Avoid a retained copy in the process-global buffered stdin.
    let fd = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let m = fd.metadata()?;
    ensure!(
        protected(m.uid(), m.mode(), m.nlink()),
        "a protected root-owned pipe or private regular file is required on stdin"
    );
    // SAFETY: PR_SET_DUMPABLE accepts the integer 0 and no pointers.
    ensure!(
        unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } == 0,
        "cannot protect enrollment input"
    );
    Key::read(fd)
}

#[cfg(test)]
#[test]
fn only_one_bounded_key_and_no_echoes() {
    let token = "tskey-auth-offline-test-only";
    for valid in [
        token.to_owned(),
        format!("{token}\n"),
        format!("tskey-auth-{}", "X".repeat(512)),
    ] {
        let key = Key::read(valid.as_bytes()).unwrap();
        assert_eq!(key.text(), valid.trim_end());
    }
    for bad in [
        "".to_owned(),
        format!("{token}\n{token}"),
        format!("{token}\0"),
        format!(" {token}"),
        format!("{token}\r\n"),
        "tskey-auth-short".into(),
        format!("tskey-auth-{}", "X".repeat(513)),
    ] {
        let error = Key::read(bad.as_bytes()).err().unwrap();
        assert!(!format!("{error:#}").contains("tskey-"));
    }
}

#[cfg(test)]
#[test]
fn key_source_excludes_terminals_sockets_other_users_and_shared_files() {
    for (kind, mode) in [(libc::S_IFIFO, 0o600), (libc::S_IFREG, 0o400)] {
        assert!(protected(0, kind | mode, 1));
        assert!(!protected(1000, kind | mode, 1));
        assert!(!protected(0, kind | mode | 0o040, 1));
        assert!(!protected(0, kind | mode, 2));
    }
    for kind in [libc::S_IFCHR, libc::S_IFSOCK, libc::S_IFLNK, libc::S_IFDIR] {
        assert!(!protected(0, kind | 0o600, 1));
    }
}
