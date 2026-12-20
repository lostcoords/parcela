//! Explicit VCS checkout creation. Discovery remains read-only.
use super::git;
use crate::{process, project::config, project::discovery};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[derive(Debug, Serialize)]
pub struct CreatedCheckout {
    pub root: PathBuf,
    pub source: PathBuf,
    pub vcs: &'static str,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// The shared CLI and dashboard default. Reviewing it must not create any directories.
pub fn default_destination(source: &Path, name: &str) -> Result<PathBuf> {
    let main = config::main_checkout(source).context("checkout creation needs Git or jj")?;
    let leaf = checkout_leaf(&main, name)?;
    Ok(
        match crate::state::host::Host::current()?.worktrees_directory()? {
            Some(directory) => directory.join(leaf),
            None => main.with_file_name(leaf),
        },
    )
}

fn checkout_leaf(main: &Path, name: &str) -> Result<String> {
    let base = main.file_name().context("repository needs a name")?;
    Ok(format!("{}-{name}", base.to_string_lossy()))
}

fn repository(source: &Path) -> Result<&Path> {
    source
        .ancestors()
        .find(|path| {
            path.join(".jj").symlink_metadata().is_ok()
                || path.join(".git").symlink_metadata().is_ok()
        })
        .context("checkout creation needs a Git repository or jj workspace")
}

pub(crate) fn default_revision(source: &Path) -> Result<&'static str> {
    Ok(
        if repository(source)?.join(".jj").symlink_metadata().is_ok() {
            "@"
        } else {
            "HEAD"
        },
    )
}

pub enum StartPoint<'a> {
    Revision(Option<&'a str>),
    Branch(&'a str),
    NewBranch {
        branch: &'a str,
        revision: Option<&'a str>,
    },
}

/// Create a checkout without moving existing branches, running services, or copying ignored files.
pub fn create(
    source: &Path,
    directory: Option<&Path>,
    name: &str,
    start: StartPoint<'_>,
) -> Result<CreatedCheckout> {
    create_at(source, Placement::Configured(directory), name, start)
}

/// Native selection stops at the nearest checkout, including a broken or
/// dangling VCS marker. Silently falling through could launch parent code.
pub(crate) fn native_project_root(path: &Path) -> Result<Option<PathBuf>> {
    ensure!(path.is_dir(), "select a project directory with -C");
    for source in path.ancestors() {
        if regular_manifest(source)? {
            return Ok(Some(source.to_owned()));
        }
        for marker in [".jj", ".git"] {
            let file = source.join(marker);
            match file.symlink_metadata() {
                Ok(_) => return Ok(None),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => {
                    return Err(error).with_context(|| format!("inspect {}", file.display()));
                }
            }
        }
    }
    Ok(None)
}

pub(crate) fn create_jj_sibling(
    source: &Path,
    name: &str,
    registered: &[PathBuf],
) -> Result<CreatedCheckout> {
    let sibling = sibling_directory(source, name, registered)?;
    create_at(
        source,
        Placement::Sibling(&sibling),
        name,
        StartPoint::Revision(None),
    )
}

/// A native checkout is always a sibling of the selected repository, even
/// when the manifest lives below its root or a legacy profile points elsewhere.
pub(crate) fn sibling_directory(
    source: &Path,
    name: &str,
    registered: &[PathBuf],
) -> Result<PathBuf> {
    config::dns_label(name).context("choose a checkout name like signup")?;
    let root = repository(source)?;
    let main = config::main_checkout(source).context("cannot identify the main checkout")?;
    let sibling = root.with_file_name(checkout_leaf(&main, name)?);
    ensure!(
        !registered.iter().any(|path| path.starts_with(&sibling)),
        "path_conflict: a registered workspace still owns a path in {sibling:?}. Inspect parcela status --worktrees before creating a new checkout"
    );
    destination(source, root, Placement::Sibling(&sibling), name)
}

/// The owner browser can request a name, never a path, branch or revset.
/// Use exactly this commit again after the one-use approval is consumed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GitSibling {
    pub directory: PathBuf,
    pub commit: String,
    pub manifest: [u8; 32],
    agent: bool,
}

// Git may convert LF to CRLF on checkout. Keep every other byte, including
// whitespace inside YAML block scalars and the presence of a final newline.
fn manifest_fingerprint(text: &str) -> [u8; 32] {
    Sha256::digest(text.replace("\r\n", "\n")).into()
}

impl GitSibling {
    pub fn review(
        source: &Path,
        project_id: &str,
        name: &str,
        registered: &[PathBuf],
    ) -> Result<Self> {
        Self::pin(source, project_id, name, registered, true)
    }

    pub fn for_cli(
        source: &Path,
        project_id: &str,
        name: &str,
        registered: &[PathBuf],
    ) -> Result<Self> {
        Self::pin(source, project_id, name, registered, false)
    }

    fn pin(
        source: &Path,
        project_id: &str,
        name: &str,
        registered: &[PathBuf],
        agent: bool,
    ) -> Result<Self> {
        let directory = sibling_directory(source, name, registered)?;
        let root = repository(source)?;
        ensure!(
            root.join(".jj")
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
            "use parcela create for jj"
        );
        let commit = capture(checkout_git(root, agent).args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            "HEAD^{commit}",
        ]))
        .context("Commit parcela.yaml in a local Git revision first.")?;
        let commit = commit.trim().to_owned();
        ensure!(
            matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid Git commit"
        );
        // Check the actual committed bytes, not the potentially dirty working
        // tree. Materialized files are checked again before registration.
        let blob = require_git_manifest(root, source, &commit, agent)?;
        let output = process::capture(
            checkout_git(root, agent).args(["cat-file", "blob", &blob]),
            Duration::from_secs(10),
            config::MANIFEST_LIMIT,
        )
        .context("cannot read parcela.yaml from local HEAD. Commit a file of at most 1 MiB")?;
        ensure!(
            output.status.success(),
            "cannot read parcela.yaml from local HEAD"
        );
        let text = std::str::from_utf8(&output.stdout)
            .context("commit a UTF-8 parcela.yaml to local HEAD")?;
        let manifest = config::Manifest::parse_native(text)
            .context("commit a valid parcela.yaml to local HEAD before using parcela create")?;
        ensure!(
            manifest.project.id == project_id,
            "the project in local HEAD differs from this checkout. Commit parcela.yaml for the same project before using parcela create"
        );
        Ok(Self {
            directory,
            commit,
            manifest: manifest_fingerprint(text),
            agent,
        })
    }

    pub fn verify_manifest(&self, text: &str) -> Result<()> {
        ensure!(
            self.manifest == manifest_fingerprint(text),
            "the checked out parcela.yaml differs from the reviewed Git revision"
        );
        Ok(())
    }

    pub fn create(&self, source: &Path, name: &str) -> Result<CreatedCheckout> {
        let created = create_at(
            source,
            Placement::Reviewed(self),
            name,
            StartPoint::Revision(Some(&self.commit)),
        )?;
        ensure!(
            created.revision == self.commit && created.root == self.directory,
            "checkout changed. Inspect the retained checkout at {}",
            created.root.display()
        );
        Ok(created)
    }
}

pub(crate) fn checkout_git(root: &Path, agent: bool) -> Command {
    let mut command = git(root);
    if agent {
        discovery::isolate_agent_tool(&mut command);
    }
    command
        .arg("--git-dir")
        .arg(root.join(".git"))
        .arg("--work-tree")
        .arg(root)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn regular_manifest(source: &Path) -> Result<bool> {
    let file = source.join("parcela.yaml");
    match file.symlink_metadata() {
        Ok(metadata) => {
            ensure!(
                metadata.is_file(),
                "expected a regular file at {}",
                file.display()
            );
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("inspect {}", file.display())),
    }
}

#[derive(Clone, Copy)]
enum Placement<'a> {
    Configured(Option<&'a Path>),
    Sibling(&'a Path),
    Reviewed(&'a GitSibling),
}

fn create_at(
    source: &Path,
    placement: Placement<'_>,
    name: &str,
    start: StartPoint<'_>,
) -> Result<CreatedCheckout> {
    config::dns_label(name)?;
    let sibling = !matches!(placement, Placement::Configured(_));
    let source = source.canonicalize()?;
    let repository = repository(&source)?;
    let jj = repository.join(".jj").symlink_metadata().is_ok();
    let git_command = |root: &Path| match placement {
        Placement::Reviewed(plan) => checkout_git(root, plan.agent),
        _ => git(root),
    };
    if sibling {
        ensure!(
            jj == matches!(placement, Placement::Sibling(_)),
            "repository_changed"
        );
        let metadata = repository
            .join(if jj { ".jj" } else { ".git" })
            .symlink_metadata()?;
        ensure!(
            metadata.is_dir() || !jj && metadata.is_file(),
            "invalid repository metadata. No VCS fallback was attempted"
        );
    }
    let (mut command, revision, branch) = if jj {
        ensure!(
            repository.join(".jj").is_dir(),
            "invalid jj metadata; no Git fallback performed"
        );
        let StartPoint::Revision(revision) = start else {
            anyhow::bail!("--branch and --new-branch require a Git repository without jj");
        };
        ensure!(
            !discovery::discover(&source)?
                .iter()
                .any(|checkout| checkout.name.as_deref() == Some(name)),
            "jj workspace {name} already exists"
        );
        let mut command = Command::new("jj");
        command.arg("--repository").arg(repository).args([
            "workspace",
            "add",
            "--name",
            name,
            "--revision",
            revision.unwrap_or("@"),
        ]);
        if sibling {
            command.arg("--no-colocate");
        }
        (command, None, None)
    } else {
        let mut command = git_command(repository);
        if let Placement::Reviewed(plan) = placement {
            disable_checkout_filters(repository, &mut command, plan.agent)?;
        }
        command.args(["worktree", "add", "--no-guess-remote"]);
        let (target, branch) = match start {
            StartPoint::Revision(revision) => {
                command.arg("--detach");
                let commit = match placement {
                    Placement::Reviewed(plan) => plan.commit.clone(),
                    _ => git_commit(repository, revision)?,
                };
                (commit, None)
            }
            StartPoint::Branch(branch) => {
                check_branch(repository, branch)?;
                capture(git(repository).args([
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch}"),
                ]))
                .with_context(|| {
                    format!("no local Git branch {branch:?}; use --new-branch to create one")
                })?;
                (branch.into(), Some(branch.to_owned()))
            }
            StartPoint::NewBranch { branch, revision } => {
                check_branch(repository, branch)?;
                command.args(["-b", branch]);
                (git_commit(repository, revision)?, Some(branch.to_owned()))
            }
        };
        (command, Some(target), branch)
    };
    let destination = destination(&source, repository, placement, name)?;
    if sibling {
        // Both VCS tools accept pre-existing empty directories. Claim the
        // name exclusively so a concurrent creator cannot enter this tree.
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&destination)
            .with_context(|| format!("reserve new checkout {}", destination.display()))?;
    }
    command.arg(&destination).args(revision);
    capture(&mut command).with_context(|| {
        format!(
            "create checkout {}; a partial checkout, if any, was retained",
            destination.display()
        )
    })?;
    let root = destination.canonicalize()?;
    let relative = source.strip_prefix(repository)?;
    let source = if relative.as_os_str().is_empty() {
        root.clone()
    } else {
        root.join(relative)
    };
    ensure!(
        source
            .canonicalize()
            .is_ok_and(|path| path == source && path.is_dir()),
        "project directory is missing or redirected in the new revision; checkout retained at {}",
        root.display()
    );
    if sibling {
        let retained = || {
            format!(
                "parcela.yaml missing or redirected in the new revision. Checkout retained at {}",
                root.display()
            )
        };
        ensure!(
            regular_manifest(&source).with_context(retained)?,
            "{}",
            retained()
        );
    }
    let revision = if jj {
        capture(Command::new("jj").arg("--repository").arg(&root).args([
            "--ignore-working-copy",
            "--no-pager",
            "log",
            "--no-graph",
            "-r",
            "@-",
            "--template",
            "commit_id",
        ]))?
    } else {
        capture(git_command(&root).args(["rev-parse", "HEAD"]))?
    };
    Ok(CreatedCheckout {
        root,
        source,
        vcs: if jj { "jj" } else { "git" },
        revision: revision.trim().into(),
        branch,
    })
}

/// A branch review must not create refs or expose repository diagnostics to the browser.
pub(crate) fn review_branch(
    source: &Path,
    branch: &str,
    new: bool,
) -> Result<String, &'static str> {
    let unavailable = "Cannot inspect the local Git repository.";
    let root = repository(source).map_err(|_| unavailable)?;
    if default_revision(source).map_err(|_| unavailable)? != "HEAD" {
        return Err("Branch selection requires a Git repository without jj.");
    }
    check_branch(root, branch).map_err(|_| "Enter a valid local branch name.")?;
    let reference = format!("refs/heads/{branch}");
    // A pattern can include nested refs. Match the complete ref before using its commit.
    let refs = capture(git(root).args([
        "for-each-ref",
        "--format=%(refname) %(objectname) %(if)%(worktreepath)%(then)busy%(end)",
        &reference,
    ]))
    .map_err(|_| unavailable)?;
    let found = refs.lines().find_map(|line| {
        let (name, rest) = line.split_once(' ')?;
        (name == reference).then(|| rest.split_once(' ')).flatten()
    });
    match (new, found) {
        (true, None) => {
            git_commit(root, None).map_err(|_| "Commit your changes before creating a new branch.")
        }
        (true, Some(_)) => Err("This local branch already exists."),
        (false, None) => Err("This local branch does not exist."),
        (false, Some((commit, ""))) => Ok(commit.to_owned()),
        (false, Some(_)) => Err("This branch is already checked out in a worktree."),
    }
}

fn check_branch(repository: &Path, branch: &str) -> Result<()> {
    // Git can expand checkout shorthand such as @{-1}. Require a literal local name.
    let checked = capture(git(repository).args(["check-ref-format", "--branch", branch]))?;
    ensure!(
        checked.trim_end() == branch,
        "expected a literal Git branch name"
    );
    Ok(())
}

fn git_commit(repository: &Path, revision: Option<&str>) -> Result<String> {
    let pinned = capture(git(repository).args([
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{}^{{commit}}", revision.unwrap_or("HEAD")),
    ]))?;
    Ok(pinned.trim().to_owned())
}

/// A tracked .gitattributes file can select an external command even when
/// hooks are disabled. Suppress optional drivers for this checkout only.
/// A required driver still fails closed. Use Git directly for that workflow.
fn disable_checkout_filters(root: &Path, command: &mut Command, agent: bool) -> Result<()> {
    let keys =
        capture(checkout_git(root, agent).args(["config", "--null", "--name-only", "--list"]))?;
    for key in keys.split_terminator('\0') {
        if key.starts_with("filter.")
            && [".clean", ".smudge", ".process"]
                .iter()
                .any(|suffix| key.ends_with(suffix))
        {
            ensure!(
                !key.contains(['=', '\r', '\n']),
                "cannot safely disable an external checkout filter. Use Git directly"
            );
            command.arg("-c").arg(format!("{key}="));
        }
    }
    command.args(["-c", "submodule.recurse=false"]);
    Ok(())
}

fn require_git_manifest(root: &Path, source: &Path, commit: &str, agent: bool) -> Result<String> {
    let relative = source.strip_prefix(root)?.join("parcela.yaml");
    let literal = format!(":(literal){}", relative.display());
    let entry = capture(checkout_git(root, agent).args([
        "ls-tree",
        "--full-tree",
        "-z",
        commit,
        "--",
        &literal,
    ]))?;
    ensure!(
        entry.starts_with("100644 blob ") || entry.starts_with("100755 blob "),
        "commit {} as a regular file before using parcela create. Git uses local HEAD",
        relative.display()
    );
    let (header, _) = entry.split_once('\t').context("invalid Git tree entry")?;
    let blob = header
        .split_ascii_whitespace()
        .nth(2)
        .context("missing blob id")?;
    ensure!(
        blob.len() == commit.len() && blob.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid Git blob id"
    );
    Ok(blob.to_owned())
}

fn destination(
    source: &Path,
    repository: &Path,
    placement: Placement<'_>,
    name: &str,
) -> Result<PathBuf> {
    let path = match placement {
        Placement::Sibling(path) => path.to_owned(),
        Placement::Reviewed(plan) => plan.directory.clone(),
        Placement::Configured(directory) => {
            let default = default_destination(source, name)?;
            let path = directory.unwrap_or(&default);
            // The dashboard passes the reviewed default explicitly. Custom parents must already exist.
            if path == default {
                let parent = path
                    .parent()
                    .context("checkout destination needs a parent directory")?;
                fs::create_dir_all(parent)
                    .with_context(|| format!("create {}", parent.display()))?;
            }
            path.to_owned()
        }
    };
    let parent = path
        .parent()
        .context("checkout destination needs a parent directory")?;
    let parent = if parent == Path::new("") {
        Path::new(".")
    } else {
        parent
    };
    let destination = parent.canonicalize()?.join(
        path.file_name()
            .context("checkout destination needs a name")?,
    );
    ensure!(
        destination
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
        "checkout destination already exists or cannot be inspected: {}",
        destination.display()
    );
    if let Placement::Reviewed(plan) = placement {
        ensure!(destination == plan.directory, "checkout parent changed");
    }
    ensure!(
        !destination.starts_with(repository),
        "create the checkout outside the source repository"
    );
    Ok(destination)
}

fn capture(command: &mut Command) -> Result<String> {
    let output = process::capture(command, Duration::from_secs(60), 512_000)?;
    ensure!(
        output.status.success(),
        "{} failed: {}",
        command.get_program().to_string_lossy(),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}
