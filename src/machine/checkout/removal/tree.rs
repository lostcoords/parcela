//! Both VCSs delete files that their status commands omit, including
//! per-worktree metadata. Verify every entry without following symlinks.
use super::{CHANGED, DIRTY, UNSUPPORTED};
use anyhow::{Context, Result, anyhow, ensure};
use sha1::{Digest, Sha1};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Read,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// st_dev alone does not detect a bind mount of a directory on the same volume.
#[cfg(target_os = "linux")]
fn mount(path: &Path, _: &fs::Metadata) -> Result<u64> {
    use std::{ffi::CString, mem::MaybeUninit};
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

// Compare directory entries again after the bounded content scan.
// ctime catches a rewrite that restores a file's original modification time.
#[derive(PartialEq, Eq)]
pub(super) struct FileState {
    inode: u64,
    bytes: u64,
    ctime: (i64, i64),
}

pub(super) type Files = HashMap<PathBuf, FileState>;

pub(super) enum Layout<'a> {
    Git(&'a Path),
    Jj { store: &'a Path, git: &'a Path },
}

/// Return all physical source files and symlinks, excluding VCS metadata.
pub(super) fn verify(root: &Path, main: &Path, layout: Layout<'_>) -> Result<Files> {
    // SAFETY: getuid takes no arguments.
    let uid = unsafe { libc::getuid() };
    let base = main.symlink_metadata()?;
    let volume = mount(main, &base)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut files = Files::new();
    let jj = root.join(".jj");
    let git_marker = root.join(".git");
    let (control, shared) = match layout {
        Layout::Git(control) => (control, control),
        Layout::Jj { store, .. } => (jj.as_path(), store),
    };
    for top in [root, shared] {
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
                if top == shared {
                    ensure!(meta.uid() == uid, "{CHANGED}");
                }
            }
        }
    }
    let verify_entry = |path: &Path| -> Result<fs::Metadata> {
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.uid() == uid
                && (meta.mode() & 0o022 == 0 || meta.is_symlink())
                && meta.dev() == base.dev()
                && mount(path, &meta)? == volume,
            "{CHANGED}"
        );
        Ok(meta)
    };
    if let Layout::Jj { store, git } = layout {
        // The target owns its working-copy metadata. The operation also
        // writes the shared operation log, index and workspace inventory.
        ensure!(
            verify_entry(store)?.is_dir() && verify_entry(git)?.is_dir(),
            "{CHANGED}"
        );
        for dir in [
            "op_heads",
            "op_heads/heads",
            "op_store",
            "op_store/operations",
            "op_store/views",
            "index",
            "index/op_links",
            "index/segments",
            "workspace_store",
            "store",
            "store/extra",
        ] {
            ensure!(verify_entry(&store.join(dir))?.is_dir(), "{CHANGED}");
        }
        for file in ["workspace_store/index", "store/type", "store/git_target"] {
            ensure!(verify_entry(&store.join(file))?.is_file(), "{CHANGED}");
        }
        for dir in ["objects", "refs"] {
            ensure!(verify_entry(&git.join(dir))?.is_dir(), "{CHANGED}");
        }
    }
    for top in [root, control] {
        let mut pending = vec![top.to_owned()];
        let mut remaining = 100_000usize;
        while let Some(path) = pending.pop() {
            let meta = verify_entry(&path)?;
            if !meta.is_dir() {
                ensure!(
                    path != top && (meta.is_file() || (top == root && meta.is_symlink())),
                    "{CHANGED}"
                );
                if top == root && path != git_marker {
                    files.insert(
                        path,
                        FileState {
                            inode: meta.ino(),
                            bytes: meta.len(),
                            ctime: (meta.ctime(), meta.ctime_nsec()),
                        },
                    );
                }
                continue;
            }
            let mut children = fs::read_dir(&path)?.peekable();
            if top == root {
                // An empty directory cannot be part of the recorded tree.
                ensure!(children.peek().is_some(), "{UNSUPPORTED}");
            }
            for item in children {
                remaining = remaining.checked_sub(1).context(UNSUPPORTED)?;
                ensure!(Instant::now() < deadline, "{UNSUPPORTED}");
                let child = item?.path();
                if top == control {
                    control_entry(&layout, top, &child)?;
                } else {
                    if child == jj && matches!(layout, Layout::Jj { .. }) {
                        continue; // Checked separately as the control tree.
                    }
                    let name = child.file_name().context(CHANGED)?;
                    ensure!(
                        name != ".jj"
                            && (name != ".git"
                                || (path == root && matches!(layout, Layout::Git(_)))),
                        "{UNSUPPORTED}"
                    );
                }
                pending.push(child);
            }
        }
    }
    Ok(files)
}

fn control_entry(layout: &Layout<'_>, top: &Path, child: &Path) -> Result<()> {
    // Keep in-progress operations, worktree-specific settings
    // and any unknown administrative state for manual review.
    const GIT: &[&str] = &[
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
    const JJ: &[&str] = &[
        "repo",
        "working_copy",
        "working_copy/type",
        "working_copy/checkout",
        "working_copy/tree_state",
    ];
    let relative = child.strip_prefix(top)?.to_str().context(CHANGED)?;
    let expected = match layout {
        Layout::Git(_) => GIT,
        Layout::Jj { .. } => JJ,
    };
    ensure!(expected.contains(&relative), "{UNSUPPORTED}");
    if matches!(layout, Layout::Jj { .. }) {
        let meta = child.symlink_metadata()?;
        ensure!(
            if relative == "working_copy" {
                meta.is_dir()
            } else {
                meta.is_file() && meta.nlink() == 1
            },
            "{UNSUPPORTED}"
        );
    }
    Ok(())
}

const FILE_LIMIT: u64 = 64 * 1024 * 1024;
const TREE_LIMIT: u64 = 256 * 1024 * 1024;
const LIMIT_MESSAGE: &str = "Keep the folder and inspect it on the host. Dashboard removal checks up to 64 MiB per file and 256 MiB per worktree.";

pub(super) fn check_sizes(files: &Files) -> Result<()> {
    let mut remaining = TREE_LIMIT;
    for file in files.values() {
        ensure!(file.bytes <= FILE_LIMIT, "{LIMIT_MESSAGE}");
        remaining = remaining.checked_sub(file.bytes).context(LIMIT_MESSAGE)?;
    }
    Ok(())
}

/// Compute the Git blob ID over exact bytes, including symlink targets,
/// independent of the VCS's mtime cache or working-copy filters.
fn blob<D: Digest>(
    path: &Path,
    expected_size: u64,
    buffer: &mut [u8],
) -> Result<(&'static str, String)> {
    let meta = path.symlink_metadata()?;
    let size = meta.len();
    ensure!(size == expected_size && size <= FILE_LIMIT, "{CHANGED}");
    let mut hash = D::new();
    hash.update(format!("blob {size}\0"));
    let mode = if meta.is_symlink() {
        let link = path.read_link()?;
        let bytes = link.as_os_str().as_bytes();
        ensure!(bytes.len() as u64 == size, "{DIRTY}");
        hash.update(bytes);
        "120000"
    } else {
        ensure!(meta.is_file(), "{DIRTY}");
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let opened = file.metadata()?;
        ensure!(
            opened.dev() == meta.dev() && opened.ino() == meta.ino(),
            "{CHANGED}"
        );
        let mut input = file.take(size + 1);
        loop {
            let count = input.read(buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        ensure!(input.limit() == 1, "{DIRTY}");
        if meta.mode() & 0o111 == 0 {
            "100644"
        } else {
            "100755"
        }
    };
    Ok((
        mode,
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

/// Exact relative path to (Git file mode, blob ID) in the reviewed commit.
pub(super) type Recorded<'a> = HashMap<&'a str, (&'a str, &'a str)>;

pub(super) fn compare(
    root: &Path,
    git: &Path,
    commit: &str,
    files: &Files,
    mut recorded: Recorded<'_>,
) -> Result<()> {
    ensure!(recorded.len() == files.len(), "{DIRTY}");
    let mut buffer = vec![0; 64 * 1024];
    // Open only paths found in the physical walk, never paths from a template.
    let mut objects = Vec::new();
    let mut size = 0;
    let deadline = Instant::now() + Duration::from_secs(15);
    for (path, file) in files {
        let relative = path
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .context(DIRTY)?;
        let expected = recorded.remove(relative).context(DIRTY)?;
        let (mode, id) = match commit.len() {
            40 => blob::<Sha1>(path, file.bytes, &mut buffer),
            64 => blob::<sha2::Sha256>(path, file.bytes, &mut buffer),
            _ => anyhow::bail!("{CHANGED}"),
        }
        .map_err(|_| anyhow!(DIRTY))?;
        ensure!(expected == (mode, id.as_str()), "{DIRTY}");
        objects.push((id, file.bytes as usize));
        size += file.bytes;
        if size >= 4 * 1024 * 1024 || objects.len() == 4096 {
            read_objects(git, &objects, deadline).map_err(|_| anyhow!(CHANGED))?;
            objects.clear();
            size = 0;
        }
    }
    if !objects.is_empty() {
        read_objects(git, &objects, deadline).map_err(|_| anyhow!(CHANGED))?;
    }
    Ok(())
}

// A listing can still contain an ID after the object was lost. Even a diff
// can read from the working copy. Read the named Git objects directly and
// verify their bytes before discarding the only remaining copy on disk.
fn read_objects(git: &Path, objects: &[(String, usize)], deadline: Instant) -> Result<()> {
    use std::{
        io::{Seek, Write},
        process::Command,
    };
    let mut input = tempfile::tempfile()?;
    let mut limit = 0;
    for (id, size) in objects {
        writeln!(input, "{id}")?;
        limit += size + 96;
    }
    input.rewind()?;
    let mut command = Command::new("git");
    crate::project::discovery::isolate_agent_tool(&mut command);
    command.arg("--git-dir").arg(git).args([
        "--no-replace-objects",
        "--no-optional-locks",
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
        "cat-file",
        "--batch",
        "--buffer",
    ]);
    let timeout = deadline
        .checked_duration_since(Instant::now())
        .context(UNSUPPORTED)?;
    let output = crate::process::capture_with_input(&mut command, timeout, limit, input.into())?;
    ensure!(
        output.status.success() && output.stderr.is_empty(),
        "{CHANGED}"
    );
    let mut bytes = output.stdout.as_slice();
    for (id, size) in objects {
        let header = format!("{id} blob {size}\n");
        let body = bytes.strip_prefix(header.as_bytes()).context(CHANGED)?;
        let (content, rest) = body.split_at_checked(*size).context(CHANGED)?;
        bytes = rest.strip_prefix(b"\n").context(CHANGED)?;
        let actual = match id.len() {
            40 => digest_object::<Sha1>(content),
            64 => digest_object::<sha2::Sha256>(content),
            _ => anyhow::bail!("{CHANGED}"),
        };
        ensure!(actual == *id, "{CHANGED}");
    }
    ensure!(bytes.is_empty(), "{CHANGED}");
    Ok(())
}

fn digest_object<D: Digest>(bytes: &[u8]) -> String {
    let mut hash = D::new();
    hash.update(format!("blob {}\0", bytes.len()));
    hash.update(bytes);
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
