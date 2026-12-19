//! Guest-side validation is independent of the producer. Check the entire
//! transfer before returning even a single relative name. No file I/O here.
use super::{
    MAX_DEPTH, MAX_ENTRIES, MAX_FILE, MAX_FILES, MAX_PATH, MAX_TOTAL, component, supported,
};
use crate::review::source::sha256;
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, btree_map::Entry};

pub(super) const MAGIC: &[u8] = b"PARCELA1\n";
const HEADER: usize = 9;
pub const MAX_BUNDLE: usize = MAGIC.len() + MAX_TOTAL + MAX_FILES * (HEADER + MAX_PATH);
const BAD: &str = "invalid review source transfer";

pub struct Record<'a> {
    pub path: &'a str,
    pub executable: bool,
    pub bytes: &'a [u8],
}

fn take<'a>(input: &mut &'a [u8], size: usize) -> Result<&'a [u8]> {
    let (bytes, rest) = input.split_at_checked(size).context(BAD)?;
    *input = rest;
    Ok(bytes)
}

/// The expected SHA-256 comes from the trusted broker's launch metadata,
/// independently of the source device. Never accept a digest in the file.
pub fn records<'a>(data: &'a [u8], expected: &str) -> Result<Vec<Record<'a>>> {
    ensure!(data.len() <= MAX_BUNDLE && sha256(data) == expected, BAD);
    let mut input = data.strip_prefix(MAGIC).context(BAD)?;
    let mut result = Vec::new();
    let mut names = BTreeMap::new();
    let mut previous = "";
    let mut remaining = MAX_TOTAL;
    while !input.is_empty() {
        let header = take(&mut input, HEADER)?;
        let path_len = u32::from_be_bytes(header[..4].try_into()?) as usize;
        let size = u32::from_be_bytes(header[4..8].try_into()?) as usize;
        ensure!(
            result.len() < MAX_FILES && path_len <= MAX_PATH && size <= MAX_FILE && header[8] <= 1,
            BAD
        );
        remaining = remaining.checked_sub(size).context(BAD)?;
        let path =
            std::str::from_utf8(take(&mut input, path_len)?).map_err(|_| anyhow::anyhow!(BAD))?;
        ensure!(path > previous, BAD);
        previous = path;
        let mut end = 0;
        for (index, part) in path.split('/').enumerate() {
            ensure!(index < MAX_DEPTH && component(part), BAD);
            end += part.len();
            let prefix = &path[..end];
            let dir = end < path.len();
            match names.entry(prefix.to_ascii_lowercase()) {
                Entry::Vacant(entry) => {
                    entry.insert((prefix, dir));
                }
                Entry::Occupied(entry) => ensure!(dir && *entry.get() == (prefix, true), BAD),
            }
            ensure!(names.len() <= MAX_ENTRIES, BAD);
            end += 1;
        }
        let bytes = take(&mut input, size)?;
        ensure!(supported(bytes), BAD);
        result.push(Record {
            path,
            executable: header[8] == 1,
            bytes,
        });
    }
    ensure!(!result.is_empty(), BAD);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(paths: &[&str]) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        for path in paths {
            bytes.extend_from_slice(&(path.len() as u32).to_be_bytes());
            bytes.extend_from_slice(&[0, 0, 0, 1, 0]);
            bytes.extend_from_slice(path.as_bytes());
            bytes.push(17);
        }
        bytes
    }

    #[test]
    fn the_guest_refuses_ambiguous_or_partial_exports_before_extraction() -> Result<()> {
        let good = bundle(&["app.py", "sub/a", "sub/b"]);
        assert_eq!(records(&good, &sha256(&good))?.len(), 3);
        assert!(records(&good, &"f".repeat(64)).is_err());
        for paths in [
            &[][..],
            &["."],
            &["a/../other"],
            &["/absolute"],
            &["a//b"],
            &[".git/index"],
            &["file", "file/sub"],
            &["a", "a"],
            &["b", "a"],
            &["First/a", "first/b"],
            &["A", "a"],
            &["d/x", "d/x"],
            &[".jj/store"],
            &["src/..\\name"],
        ] {
            let malformed = bundle(paths);
            assert!(records(&malformed, &sha256(&malformed)).is_err());
        }
        for i in 0..8 {
            let mut malformed = good.clone();
            malformed[MAGIC.len() + i] = 0xff;
            assert!(records(&malformed, &sha256(&malformed)).is_err());
        }
        let mut malformed = good.clone();
        malformed[MAGIC.len() + 8] = 2;
        assert!(records(&malformed, &sha256(&malformed)).is_err());
        let mut truncated = good;
        truncated.pop();
        assert!(records(&truncated, &sha256(&truncated)).is_err());
        Ok(())
    }
}
