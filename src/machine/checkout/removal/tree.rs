//! Git removes the full source tree and its per-worktree control directory.
//! Neither a clean Git status nor its index lists every path underneath.
use super::{CHANGED, UNSUPPORTED};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::Path,
    time::{Duration, Instant},
};

/// st_dev alone does not detect a bind mount of a directory on the same volume.
#[cfg(target_os = "linux")]
fn mount(path: &Path, _: &fs::Metadata) -> Result<u64> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let name = CString::new(path.as_os_str().as_bytes())?;
    let mut stat = MaybeUninit::<libc::statx>::uninit();
    // SAFETY: name is NUL-terminated and stat points to a writable statx.
    let result = unsafe {
        libc::statx(
            libc::AT_FDCWD,
            name.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW | libc::AT_NO_AUTOMOUNT,
            libc::STATX_MNT_ID,
            stat.as_mut_ptr(),
        )
    };
    ensure!(result == 0, "{CHANGED}");
    // SAFETY: statx succeeded, the requested field is checked below.
    let stat = unsafe { stat.assume_init() };
    ensure!(stat.stx_mask & libc::STATX_MNT_ID != 0, "{CHANGED}");
    Ok(stat.stx_mnt_id)
}

#[cfg(not(target_os = "linux"))]
fn mount(_: &Path, meta: &fs::Metadata) -> Result<u64> {
    Ok(meta.dev())
}

pub(super) fn verify(root: &Path, control: &Path, main: &Path) -> Result<()> {
    // SAFETY: getuid takes no arguments.
    let uid = unsafe { libc::getuid() };
    let base = main.symlink_metadata()?;
    let volume = mount(main, &base)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    for top in [root, control] {
        for parent in top.ancestors().skip(1) {
            let meta = parent.symlink_metadata()?;
            // A root-owned sticky ancestor such as /tmp cannot be used to
            // replace another user's entry.
            ensure!(
                meta.is_dir()
                    && (meta.uid() == uid || meta.uid() == 0)
                    && (meta.mode() & 0o022 == 0 || (meta.uid() == 0 && meta.mode() & 0o1000 != 0)),
                "{CHANGED}"
            );
            // Protect both ends, including mounted .git or worktrees directories.
            if parent == top.parent().context(CHANGED)? || parent.starts_with(main) {
                ensure!(
                    meta.dev() == base.dev() && mount(parent, &meta)? == volume,
                    "{CHANGED}"
                );
                if top == control {
                    ensure!(meta.uid() == uid, "{CHANGED}");
                }
            }
        }
        let mut pending = vec![top.to_owned()];
        let mut remaining = 100_000usize;
        while let Some(path) = pending.pop() {
            let meta = path.symlink_metadata()?;
            ensure!(
                meta.uid() == uid
                    && (meta.mode() & 0o022 == 0 || meta.is_symlink())
                    && meta.dev() == base.dev()
                    && mount(&path, &meta)? == volume,
                "{CHANGED}"
            );
            if !meta.is_dir() {
                ensure!(
                    path != top && (meta.is_file() || (top == root && meta.is_symlink())),
                    "{CHANGED}"
                );
                continue;
            }
            for item in fs::read_dir(&path)? {
                remaining = remaining.checked_sub(1).context(UNSUPPORTED)?;
                ensure!(Instant::now() < deadline, "{UNSUPPORTED}");
                let child = item?.path();
                if top == control {
                    // Keep in-progress operations, worktree-specific settings
                    // and any unknown administrative state for manual review.
                    const EXPECTED: &[&str] = &[
                        "HEAD",
                        "ORIG_HEAD",
                        "gitdir",
                        "commondir",
                        "index",
                        "logs",
                        "logs/HEAD",
                        "refs",
                        "COMMIT_EDITMSG",
                        "FETCH_HEAD",
                    ];
                    let relative = child.strip_prefix(top)?.to_str().context(CHANGED)?;
                    ensure!(EXPECTED.contains(&relative), "{UNSUPPORTED}");
                } else {
                    let name = child.file_name().context(CHANGED)?;
                    ensure!(
                        name != ".jj" && (name != ".git" || path == root),
                        "{UNSUPPORTED}"
                    );
                }
                pending.push(child);
            }
        }
    }
    Ok(())
}
