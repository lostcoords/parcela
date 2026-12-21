//! Disk usage for the account's registered workspace data.
use serde::Serialize;
use std::{fs, os::unix::fs::MetadataExt, path::Path};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    pub bytes: u64,
    pub modified: i64,
}

/// Walks without following symlinks. Entries that vanish or cannot be read count as empty.
pub fn usage(path: &Path) -> Usage {
    let mut total = Usage::default();
    let mut pending = vec![path.to_path_buf()];
    while let Some(path) = pending.pop() {
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        // Allocated blocks, like du: a sparse SQLite file counts for what it occupies.
        total.bytes += metadata.blocks() * 512;
        total.modified = total.modified.max(metadata.mtime());
        if metadata.is_dir()
            && let Ok(entries) = fs::read_dir(&path)
        {
            pending.extend(entries.flatten().map(|entry| entry.path()));
        }
    }
    total
}
