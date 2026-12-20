//! The owner reads one service from one registered workspace. A page is
//! anchored to the original end of the file so appends never shift history.
use crate::{
    environment::logs,
    machine::{account::catalog, policy::digest},
    project::config::dns_label,
    state::private,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, os::unix::fs::FileExt, path::Path};

// Leave room for lossy UTF-8, terminal resets, JSON escaping and the
// control envelope in each 256 KiB frame, even for a single giant line.
const PAGE: u64 = 32 * 1024;
const LOOKAHEAD: u64 = 4096;

// A final hook shares the log directory with the previous run, including
// any service literally named "teardown".
fn log_name(name: &str) -> bool {
    name == "hooks_teardown" || dns_label(name).is_ok()
}

// Bound the selector independently of each page, even in a workspace
// with many stopped services. A known service can still be read by name.
fn names(directory: &Path) -> Result<Value> {
    let mut names = BTreeSet::new();
    let mut partial = false;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let file = entry.file_name();
        if let Some(name) = file.to_str().and_then(|f| f.strip_suffix(".log"))
            && log_name(name)
            && entry.file_type()?.is_file()
        {
            names.insert(name.to_owned());
            if names.len() > 512 {
                names.pop_last();
                partial = true;
            }
        }
    }
    Ok(json!({"names": names, "partial": partial}))
}

pub(super) fn read(root: &Path, item: &catalog::Item, target: Option<&str>) -> Result<Value> {
    private::existing_directory(root)?;
    let directory = logs::directory(root);
    for dir in [&root.join("log"), &directory] {
        if fs::symlink_metadata(dir).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            ensure!(target.is_none(), "missing_log");
            return Ok(json!({"names":[], "partial":false}));
        }
        private::existing_directory(dir)?;
    }
    let Some(target) = target else {
        return names(&directory);
    };
    page(&directory, item, target)
}

fn page(directory: &Path, item: &catalog::Item, target: &str) -> Result<Value> {
    let (name, cursor) = match target.split_once('/') {
        Some((name, cursor)) => (name, Some(cursor)),
        None => (target, None),
    };
    ensure!(log_name(name), "invalid_log_name");
    // Check mode, link count, type and owner on the file actually opened.
    let file = private::credential(&directory.join(format!("{name}.log")))?;
    let meta = file.metadata()?;
    let (size, index, stamp) = match cursor {
        Some(token) => {
            let (size, rest) = token.split_once('-').context("invalid_log_page")?;
            let (index, stamp) = rest.split_once('-').context("invalid_log_page")?;
            (size.parse::<u64>()?, index.parse::<u64>()?, Some(stamp))
        }
        None => (meta.len(), 0, None),
    };
    let last = size.saturating_sub(1) / PAGE;
    ensure!(size <= meta.len() && index <= last, "stale_log_page");

    // Credentials are checked on every request. The cursor is only a
    // consistency check. Bind the workspace, revision and open file, plus
    // an anchor for a log truncated and refilled on the same inode.
    let mut material = format!(
        "{}:{}:{name}:{}:{size}:",
        item.checkout.id,
        item.revision,
        private::stable_identity(&meta),
    )
    .into_bytes();
    let offset = size.saturating_sub(256);
    let head = material.len();
    material.resize(head + (size - offset) as usize, 0);
    file.read_exact_at(&mut material[head..], offset)?;
    let identity = digest(&material);
    ensure!(stamp.is_none_or(|s| s == identity), "stale_log_page");

    let upper = size - index * PAGE;
    let lower = upper.saturating_sub(PAGE);
    let base = lower.saturating_sub(1);
    let limit = (upper + LOOKAHEAD).min(size);
    let mut buf = vec![0; (limit - base) as usize];
    file.read_exact_at(&mut buf, base)?;
    let start = boundary(&buf, (lower - base) as usize);
    let end = boundary(&buf, (upper - base) as usize);
    let text = String::from_utf8_lossy(&buf[start..end]);
    let lines: Vec<_> = text
        .lines()
        .map(|line| logs::clean_line(line, true))
        .collect();
    let token = |i| format!("{size}-{i}-{identity}");
    Ok(json!({
        "lines": lines,
        "page": last - index + 1, "pages": last + 1,
        "older": (index < last).then(|| token(index + 1)),
        "newer": (index > 0).then(|| token(index - 1)),
        "continues_before": start > 0 && buf[start-1] != b'\n',
        "continues_after": index > 0 && end > 0 && buf[end-1] != b'\n'
    }))
}

// Both neighbors calculate exactly the same cut, including when a line
// dwarfs a page. Split long lines only between UTF-8 characters.
fn boundary(buf: &[u8], at: usize) -> usize {
    if at == 0 || at == buf.len() || buf[at - 1] == b'\n' {
        return at;
    }
    let next = &buf[at..(at + LOOKAHEAD as usize).min(buf.len())];
    match next.iter().position(|b| *b == b'\n') {
        Some(offset) => at + offset + 1,
        None => {
            at + next
                .iter()
                .take(3)
                .take_while(|b| **b & 0xc0 == 0x80)
                .count()
        }
    }
}
