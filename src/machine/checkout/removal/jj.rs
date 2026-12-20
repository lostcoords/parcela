//! jj workspace remove can snapshot a dirty working copy, then delete
//! everything in the folder (including ignored files). Verify its recorded
//! revision and compare the entire disk tree without taking a snapshot.
use super::{
    CHANGED, Checkout, DIRTY, Repository, UNSUPPORTED, WorktreeRemoval, discovery, linked_root,
    missing, pointer, process, tree,
};
use anyhow::{Context, Result, anyhow, ensure};
use std::{collections::HashMap, fs, path::Path, time::Duration};

const SAVED: &str =
    "Save your changes and leave an empty jj working-copy commit, or keep the folder.";
const LINKED: &str = "Only a clean, linked jj workspace without a .git directory or file can be deleted. You can keep the folder instead.";

pub(super) fn review(checkout: &Checkout) -> Result<WorktreeRemoval> {
    let (root, files) = linked(checkout).map_err(|_| anyhow!(LINKED))?;
    let (name, commit) = target(root).map_err(|_| anyhow!(CHANGED))?;
    disposable(root, &name, &commit)?;
    compare(root, &commit, &files)?;
    // An object ID still appears in file list when its blob is missing.
    // Force jj to read the full recorded tree before discarding a disk copy.
    inspect(
        root,
        &["diff", "--stat", "--from", "root()", "--to", &commit],
    )?;
    ensure!(
        target(root).is_ok_and(|(n, c)| n == name && c == commit)
            && linked(checkout).is_ok_and(|(_, current)| current == files),
        "{CHANGED}"
    );
    Ok(WorktreeRemoval {
        root: root.to_owned(),
        commit,
        branch: None,
        jj_workspace: Some(name),
        workspace: checkout.id,
    })
}

fn linked(checkout: &Checkout) -> Result<(&Path, tree::Files)> {
    let repo = linked_root(checkout)?;
    let root = repo.root;
    let store = pointer(&root.join(".jj/repo"), "")?;
    let main = store.parent().and_then(Path::parent).context(CHANGED)?;
    ensure!(
        repo.vcs == "jj"
            && missing(&root.join(".git"))
            && store == main.join(".jj/repo")
            && !main.starts_with(root),
        "{UNSUPPORTED}"
    );
    let source = Repository::locate(main)?;
    ensure!(!source.linked && source.includes(&repo), "{CHANGED}");
    let git = pointer(&store.join("store/git_target"), "")?;
    ensure!(
        (git == store.join("store/git") || git == main.join(".git"))
            && [
                "config.toml",
                "op_heads/lock",
                "workspace_store/index.lock",
                "workspace_store/lock"
            ]
            .iter()
            .all(|path| missing(&store.join(path))),
        "{UNSUPPORTED}"
    );
    let files = tree::verify(
        root,
        main,
        tree::Layout::Jj {
            store: &store,
            git: &git,
        },
    )?;
    for file in ["checkout", "tree_state"] {
        let path = root.join(".jj/working_copy").join(file);
        ensure!(path.symlink_metadata()?.is_file(), "{CHANGED}");
    }
    for (path, value) in [
        (store.join("store/type"), "git"),
        (root.join(".jj/working_copy/type"), "local"),
    ] {
        ensure!(
            path.symlink_metadata()?.len() == value.len() as u64
                && fs::read(path)? == value.as_bytes(),
            "{UNSUPPORTED}"
        );
    }
    Ok((root, files))
}

fn target(root: &Path) -> Result<(String, String)> {
    let inventory = discovery::dashboard(root, "jj")?;
    ensure!(!inventory.incomplete, "{CHANGED}");
    let mut selected = None;
    for entry in inventory.entries {
        if entry.source.as_os_str() == root.as_os_str() {
            ensure!(selected.is_none(), "{CHANGED}");
            let name = entry.name.context(CHANGED)?;
            ensure!(
                (1..=128).contains(&name.len())
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
                "{CHANGED}"
            );
            selected = Some((name, entry.jj_commit.context(CHANGED)?));
        } else {
            ensure!(
                !entry.source.starts_with(root)
                    && !root.starts_with(&entry.source)
                    && !entry
                        .source
                        .canonicalize()
                        .is_ok_and(|p| p.starts_with(root) || root.starts_with(p)),
                "{CHANGED}"
            );
        }
    }
    selected.context(CHANGED)
}

fn inspect(root: &Path, args: &[&str]) -> Result<String> {
    let mut command = discovery::dashboard_jj(root).map_err(|_| anyhow!(CHANGED))?;
    command
        .args(["--ignore-working-copy", "--at-op=@"])
        .args(args);
    let output = process::capture(&mut command, Duration::from_secs(5), 8 * 1024 * 1024)
        .map_err(|_| anyhow!(CHANGED))?;
    ensure!(
        output.status.success() && output.stderr.is_empty(),
        "{CHANGED}"
    );
    String::from_utf8(output.stdout).map_err(|_| anyhow!(CHANGED))
}

fn disposable(root: &Path, name: &str, commit: &str) -> Result<()> {
    // The target must be the only workspace on this leaf. Its sole parent
    // preserves the complete tree after jj abandons the empty commit.
    let record = inspect(
        root,
        &[
            "log",
            "--no-graph",
            "--revisions",
            "@ | children(@)",
            "--template",
            concat!(
                r#"self.commit_id() ++ "\0" ++ self.parents().map(|p| p.commit_id()).join(" ") ++ "\0" ++ "#,
                r#"self.empty() ++ "\0" ++ self.conflict() ++ "\0" ++ self.description() ++ "\0" ++ "#,
                r#"self.bookmarks().len() ++ "\0" ++ self.tags().len() ++ "\0" ++ "#,
                r#"self.working_copies().map(|w| w.name()).join(" ") ++ "\0" ++ self.current_working_copy() ++ "\0""#,
            ),
        ],
    )?;
    let fields = record.split_terminator('\0').collect::<Vec<_>>();
    ensure!(
        matches!(fields.as_slice(), [id, parent, "true", "false", "", "0", "0", workspace, "true"]
        if *id == commit && *workspace == name && parent.len() == 40
            && parent.bytes().all(|b| b.is_ascii_hexdigit()) && parent.bytes().any(|b| b != b'0')),
        "{SAVED}"
    );
    Ok(())
}

fn compare(root: &Path, commit: &str, files: &tree::Files) -> Result<()> {
    let listing = inspect(
        root,
        &[
            "file",
            "list",
            "--revision",
            commit,
            "--template",
            r#"self.path() ++ "\0" ++ self.file_type() ++ "\0" ++ self.normal_value() ++ "\0" ++ self.executable() ++ "\0""#,
        ],
    )?;
    let fields = listing.split_terminator('\0').collect::<Vec<_>>();
    let rows = fields.chunks_exact(4);
    ensure!(
        rows.remainder().is_empty() && rows.len() == files.len(),
        "{DIRTY}"
    );
    let mut recorded = HashMap::with_capacity(files.len());
    for row in rows {
        ensure!(recorded.insert(row[0], &row[1..]).is_none(), "{CHANGED}");
    }
    let mut remaining = 256 * 1024 * 1024u64;
    // Open only paths found in the physical walk, never paths from a template.
    let mut buffer = vec![0; 64 * 1024];
    for path in files.keys() {
        let relative = path
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .context(DIRTY)?;
        let expected = recorded.remove(relative).context(DIRTY)?;
        let actual = tree::blob(path, &mut remaining, &mut buffer).map_err(|_| anyhow!(DIRTY))?;
        ensure!(
            expected == [actual.0, actual.1.as_str(), actual.2],
            "{DIRTY}"
        );
    }
    Ok(())
}

pub(super) fn remove(root: &Path, name: &str) -> Result<()> {
    // jj requires a writable working copy here. Run only against the target
    // itself, refusing automatic stale updates and divergent operation heads.
    let mut command = discovery::dashboard_jj(root).map_err(|_| anyhow!(CHANGED))?;
    command.args([
        "--at-op=@",
        "--config=snapshot.auto-update-stale=false",
        "workspace",
        "remove",
        "--",
        name,
    ]);
    let result = process::capture(&mut command, Duration::from_secs(10), 64 * 1024);
    ensure!(
        result.is_ok_and(|out| out.status.success()) && missing(root),
        "jj could not confirm removal. Inspect the workspace on the host."
    );
    Ok(())
}
