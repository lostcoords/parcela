//! Pin directories that survive branch changes and VCS-managed moves.
//! Routine checks must work without a Git or jj executable in the agent.
use crate::state::registry::{self, checkout_identity};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryId {
    root: String,
    control: String,
    pub store: String,
}

impl RepositoryId {
    pub fn verifiable(&self) -> bool {
        [&self.root, &self.control, &self.store]
            .iter()
            .all(|id| id.starts_with("born:"))
    }
}

/// A native workspace always carries the original catalog proof. Never
/// infer it from the path when planning, claiming data or starting commands.
#[derive(Clone, Debug)]
pub struct Workspace {
    pub(crate) context: registry::Workspace,
    pub(crate) identity: String,
    pub(crate) repository: Option<RepositoryId>,
    /// Account home at registration, only for owner-selected home data.
    pub(crate) data_home: Option<PathBuf>,
}

impl Workspace {
    pub(crate) fn verified(&self) -> Result<&registry::Workspace> {
        let workspace = &self.context;
        let id = &workspace.id;
        ensure!(
            self.identity.starts_with("born:")
                && self
                    .repository
                    .as_ref()
                    .is_none_or(RepositoryId::verifiable),
            "checkout_unverifiable: workspace {id} requires directory creation times for the checkout and repository"
        );
        ensure!(
            checkout_identity(&workspace.source)
                .with_context(|| format!("checkout_unavailable: inspect parcela -w {id} status"))?
                == self.identity,
            "checkout_replaced: inspect parcela -w {id} status before using this path"
        );
        let repo = Repository::locate(&workspace.source)?;
        ensure!(
            workspace.vcs == repo.vcs && self.repository == repo.identity,
            "repository_changed: cannot verify the original {} checkout for {id}",
            workspace.vcs
        );
        Ok(workspace)
    }

    #[cfg(test)]
    pub(crate) fn fixture(mut context: registry::Workspace) -> Result<Self> {
        context.source = context.source.canonicalize()?;
        let repo = Repository::locate(&context.source)?;
        context.vcs = repo.vcs.to_owned();
        Ok(Self {
            identity: checkout_identity(&context.source)?,
            repository: repo.identity,
            data_home: None,
            context,
        })
    }
}

pub struct Repository<'a> {
    pub root: &'a Path,
    pub vcs: &'static str,
    pub linked: bool,
    pub identity: Option<RepositoryId>,
}

impl<'a> Repository<'a> {
    /// Two different roots may share a repository only as VCS-linked
    /// workspaces. The selected root must still have its original control.
    pub(in crate::machine) fn includes(&self, other: &Repository<'_>) -> bool {
        if self.vcs != other.vcs {
            return false;
        }
        match (&self.identity, &other.identity) {
            (Some(a), Some(b)) if a.verifiable() && b.verifiable() => {
                if self.root == other.root {
                    a == b
                } else {
                    a.store == b.store && (self.linked || other.linked)
                }
            }
            (None, None) => self.root == other.root,
            _ => false,
        }
    }

    pub fn locate(source: &'a Path) -> Result<Self> {
        for root in source.ancestors() {
            let jj = root.join(".jj");
            if let Some(marker) = kind(&jj)? {
                ensure!(marker.is_dir(), "invalid .jj directory");
                let repo = jj.join("repo");
                let (store, linked) = match kind(&repo)? {
                    Some(k) if k.is_file() => (pointer(&repo, "")?, true),
                    Some(k) if k.is_dir() => (repo, false),
                    _ => bail!("invalid jj repository pointer"),
                };
                return Self::new(root, "jj", &jj.join("working_copy"), &store, linked);
            }
            let marker = root.join(".git");
            match kind(&marker)? {
                None => continue,
                Some(k) if k.is_dir() => return Self::new(root, "git", &marker, &marker, false),
                Some(k) => ensure!(k.is_file(), "invalid .git metadata"),
            }
            let control = pointer(&marker, "gitdir: ")?;
            let common = control.join("commondir");
            if kind(&common)?.is_none() {
                // A submodule or a repository with --separate-git-dir.
                return Self::new(root, "git", &control, &control, false);
            }
            let store = pointer(&common, "")?;
            ensure!(
                pointer(&control.join("gitdir"), "").is_ok_and(|back| back == marker),
                "Git worktree points elsewhere. Check git worktree list and repair its links before continuing"
            );
            return Self::new(root, "git", &control, &store, true);
        }
        Ok(Self {
            root: source,
            vcs: "directory",
            linked: false,
            identity: None,
        })
    }

    fn new(
        root: &'a Path,
        vcs: &'static str,
        control: &Path,
        store: &Path,
        linked: bool,
    ) -> Result<Self> {
        Ok(Self {
            root,
            vcs,
            linked,
            identity: Some(RepositoryId {
                root: checkout_identity(root)?,
                control: checkout_identity(control)?,
                store: checkout_identity(store)?,
            }),
        })
    }
}

fn kind(path: &Path) -> Result<Option<fs::FileType>> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(Some(meta.file_type())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("inspect {}", path.display())),
    }
}

fn pointer(path: &Path, prefix: &str) -> Result<PathBuf> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("inspect {}", path.display()))?;
    ensure!(file.metadata()?.is_file(), "expected a regular VCS pointer");
    let mut text = String::new();
    file.take(8193).read_to_string(&mut text)?;
    let target = text
        .strip_prefix(prefix)
        .context("invalid VCS pointer")?
        .trim_end_matches(['\r', '\n']);
    ensure!(
        !target.is_empty() && text.len() <= 8192,
        "invalid VCS pointer"
    );
    path.parent()
        .context("missing VCS pointer directory")?
        .join(target)
        .canonicalize()
        .with_context(|| format!("unresolved VCS link at {}", path.display()))
}
