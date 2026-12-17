//! Explicit VCS checkout creation. Discovery remains read-only.
use super::git;
use crate::{process, project::config, project::discovery};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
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
    let leaf = format!(
        "{}-{name}",
        main.file_name()
            .context("repository needs a name")?
            .to_string_lossy()
    );
    Ok(
        match crate::state::host::Host::current()?.worktrees_directory()? {
            Some(directory) => directory.join(leaf),
            None => main.with_file_name(leaf),
        },
    )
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
    config::dns_label(name)?;
    let source = source.canonicalize()?;
    let repository = repository(&source)?;
    let jj = repository.join(".jj").symlink_metadata().is_ok();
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
        (command, None, None)
    } else {
        let mut command = git(repository);
        command.args(["worktree", "add", "--no-guess-remote"]);
        let (target, branch) = match start {
            StartPoint::Revision(revision) => {
                command.arg("--detach");
                (git_commit(repository, revision)?, None)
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
    let destination = destination(&source, repository, directory, name)?;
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
        capture(git(&root).args(["rev-parse", "HEAD"]))?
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

fn destination(
    source: &Path,
    repository: &Path,
    directory: Option<&Path>,
    name: &str,
) -> Result<PathBuf> {
    let default = default_destination(source, name)?;
    let path = directory.unwrap_or(&default);
    let parent = path
        .parent()
        .context("checkout destination needs a parent directory")?;
    // The dashboard passes the reviewed default explicitly. Custom parents must already exist.
    if path == default {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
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
