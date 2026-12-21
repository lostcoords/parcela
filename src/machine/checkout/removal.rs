//! Delete only a verified linked checkout via its VCS's non-forced operation.
//! The caller owns the stopped registration and excludes overlapping checkouts.
mod jj;
mod tree;

use super::{Checkout, Repository, repository::pointer};
use crate::{
    process,
    project::{checkout::checkout_git, discovery, review::GitReview},
};
use anyhow::{Context, Result, anyhow, ensure};
use serde::Serialize;
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

const CHANGED: &str =
    "Could not verify this linked worktree. Check its path and status on the host.";
const DIRTY: &str =
    "Back up or move changes, untracked and ignored files before deleting this worktree.";
const UNSUPPORTED: &str =
    "Only a clean, unlocked, linked worktree can be deleted. You can keep the folder instead.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(in crate::machine) struct WorktreeRemoval {
    pub root: PathBuf,
    pub commit: String,
    pub branch: Option<String>,
    pub jj_workspace: Option<String>,
    workspace: Uuid,
}

impl WorktreeRemoval {
    pub fn review(checkout: &Checkout) -> Result<Self> {
        if checkout.vcs == "jj" {
            return jj::review(checkout);
        }
        let (root, disk) = linked_git_root(checkout).map_err(|_| anyhow!(UNSUPPORTED))?;
        tree::check_sizes(&disk)?;
        let git = discovery::dashboard(root, "git").map_err(|_| anyhow!(CHANGED))?;
        let mut selected = git.entries.iter().filter(|entry| {
            entry.source == root || entry.source.canonicalize().is_ok_and(|path| path == root)
        });
        let head = selected
            .next()
            .filter(|entry| entry.source == root)
            .and_then(|entry| entry.git.as_ref())
            .context(CHANGED)?;
        ensure!(!git.incomplete && selected.next().is_none(), "{CHANGED}");

        let (changes, current) = GitReview::snapshot(root);
        match changes {
            GitReview::Checked {
                changed: 0,
                untracked: 0,
                ..
            } => {}
            GitReview::Checked { .. } => anyhow::bail!(DIRTY),
            GitReview::Unknown { .. } => anyhow::bail!(CHANGED),
        }
        // Without exclusion rules, --others includes ignored files too.
        // 'H' excludes skip-worktree, assume-unchanged and conflicted paths.
        // A gitlink is a separate repository and needs its own review.
        let files = inspect(
            root,
            &[
                "-c",
                "core.ignoreCase=false",
                "-c",
                "core.fileMode=true",
                "-c",
                "core.trustctime=true",
                "-c",
                "core.checkStat=default",
                "-c",
                "submodule.recurse=false",
                "ls-files",
                "-v",
                "--stage",
                "--cached",
                "--others",
                "--modified",
                "-z",
            ],
        )?;
        for entry in files.split(|&b| b == 0).filter(|e| !e.is_empty()) {
            ensure!(
                !entry.starts_with(b"? ") && !entry.starts_with(b"C "),
                "{DIRTY}"
            );
            ensure!(
                entry.starts_with(b"H 100644 ")
                    || entry.starts_with(b"H 100755 ")
                    || entry.starts_with(b"H 120000 "),
                "{UNSUPPORTED}"
            );
        }
        let current = current.context(CHANGED)?;
        ensure!(
            current.head == head.head && current.branch == head.branch,
            "{CHANGED}"
        );
        let commit = current.head.context(CHANGED)?;
        check_reachability(root, &commit)?;
        compare_git(root, &commit, &disk)?;
        ensure!(linked_git_root(checkout)?.1 == disk, "{CHANGED}");
        Ok(Self {
            root: root.into(),
            commit,
            branch: current.branch,
            jj_workspace: None,
            workspace: checkout.id,
        })
    }

    pub fn remove(&self, checkout: &Checkout) -> Result<()> {
        ensure!(
            &Self::review(checkout)? == self,
            "The worktree changed. Review it again."
        );
        if let Some(name) = &self.jj_workspace {
            return jj::remove(&self.root, name);
        }
        let mut git = checkout_git(&self.root, true);
        git.args(["worktree", "remove", "--"]).arg(&self.root);
        let result = process::capture(&mut git, Duration::from_secs(10), 64 * 1024);
        ensure!(
            result.is_ok_and(|out| out.status.success()) && missing(&self.root),
            "Git could not confirm removal. Inspect the worktree on the host."
        );
        Ok(())
    }
}

// The index may treat a transformed or unchanged-looking file as clean.
// Compare the complete physical walk to HEAD, including every ignored path.
fn compare_git(root: &Path, commit: &str, disk: &tree::Files) -> Result<()> {
    let listing = inspect(
        root,
        &[
            "ls-tree",
            "-rz",
            "--full-tree",
            "--format=%(path)%x00%(objectmode)%x00%(objectname)",
            commit,
        ],
    )?;
    let fields = std::str::from_utf8(&listing)
        .map_err(|_| anyhow!(UNSUPPORTED))?
        .split_terminator('\0')
        .collect::<Vec<_>>();
    let (rows, remainder) = fields.as_chunks::<3>();
    ensure!(remainder.is_empty(), "{CHANGED}");
    let mut recorded = tree::Recorded::with_capacity(disk.len());
    for row in rows {
        ensure!(
            recorded.insert(row[0], (row[1], row[2])).is_none(),
            "{CHANGED}"
        );
    }
    tree::compare(root, &root.join(".git"), commit, disk, recorded)
}

// A reset or fetch can leave a commit reachable only through metadata
// private to this linked checkout, even after its HEAD reflog expires.
fn saved_heads(root: &Path, width: usize) -> Result<Vec<String>> {
    use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt};
    let control = pointer(&root.join(".git"), "gitdir: ")?;
    let mut heads = Vec::new();
    for name in ["ORIG_HEAD", "FETCH_HEAD"] {
        let path = control.join(name);
        if missing(&path) {
            continue;
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        ensure!(file.metadata()?.is_file(), "{CHANGED}");
        let mut bytes = Vec::new();
        file.take(256 * 1024 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 256 * 1024, "{UNSUPPORTED}");
        for line in bytes.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
            let id = line.split(|&b| b == b'\t').next().context(CHANGED)?;
            ensure!(
                heads.len() < 1024 && id.len() == width && id.iter().all(u8::is_ascii_hexdigit),
                "{UNSUPPORTED}"
            );
            heads.push(std::str::from_utf8(id)?.to_owned());
        }
    }
    Ok(heads)
}

// Deleting Git's per-worktree metadata drops its HEAD reflog too. Protect
// commits left behind by switching away from a detached HEAD. Do not use
// --reflog, which also includes unrelated worktrees and branch history.
fn check_reachability(root: &Path, commit: &str) -> Result<()> {
    let history = inspect(
        root,
        &[
            "reflog",
            "show",
            "--no-notes",
            "--no-patch",
            "--no-show-signature",
            "--format=%H",
            "--max-count=1025",
            "HEAD",
        ],
    )?;
    let heads = saved_heads(root, commit.len())?;
    let mut revisions = vec!["rev-list", "-1", commit];
    revisions.extend(heads.iter().map(String::as_str));
    for oid in std::str::from_utf8(&history)
        .map_err(|_| anyhow!(CHANGED))?
        .lines()
    {
        ensure!(
            oid.len() == commit.len() && oid.bytes().all(|b| b.is_ascii_hexdigit()),
            "{CHANGED}"
        );
        revisions.push(oid);
    }
    ensure!(revisions.len() <= 1024 + 3, "{UNSUPPORTED}");
    revisions.extend(["--not", "--branches", "--tags", "--remotes"]);
    ensure!(
        inspect(root, &revisions)?.is_empty(),
        "Create a branch or tag for commits that only this worktree still references."
    );
    Ok(())
}

fn inspect(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = process::capture(
        checkout_git(root, true).args(args),
        Duration::from_secs(3),
        8 * 1024 * 1024,
    )
    .map_err(|_| anyhow!(CHANGED))?;
    ensure!(
        output.status.success() && output.stderr.is_empty(),
        "{CHANGED}"
    );
    Ok(output.stdout)
}

fn missing(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

fn linked_root(checkout: &Checkout) -> Result<Repository<'_>> {
    checkout.validate()?;
    let repo = Repository::locate(&checkout.source)?;
    ensure!(
        repo.linked
            && repo
                .root
                .ancestors()
                .skip(1)
                .all(|p| missing(&p.join(".git")) && missing(&p.join(".jj"))),
        "{UNSUPPORTED}"
    );
    Ok(repo)
}

fn linked_git_root(checkout: &Checkout) -> Result<(&Path, tree::Files)> {
    let repo = linked_root(checkout)?;
    ensure!(repo.vcs == "git", "{UNSUPPORTED}");
    let root = repo.root;
    let marker = root.join(".git");
    let control = pointer(&marker, "gitdir: ")?;
    let store = pointer(&control.join("commondir"), "")?;
    let main = store.parent().context(CHANGED)?;
    // Reject submodules, separate Git dirs, nested repos and jj workspaces.
    ensure!(
        store == main.join(".git")
            && control.parent() == Some(store.join("worktrees").as_path())
            && missing(&main.join(".jj"))
            && missing(&control.join("locked"))
            && !main.starts_with(root),
        "{UNSUPPORTED}"
    );
    let source = Repository::locate(main)?;
    ensure!(!source.linked && source.includes(&repo), "{CHANGED}");
    let files = tree::verify(root, main, tree::Layout::Git(&control))?;
    Ok((root, files))
}
