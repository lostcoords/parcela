//! Pin directories that survive branch changes and VCS-managed moves.
//! Routine checks must work without a Git or jj executable in the agent.
use crate::state::workspace::{Role, checkout_identity};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryId {
    root: String,
    control: String,
    pub store: String,
}

impl RepositoryId {
    pub(in crate::machine) fn same_root(&self, other: &Self) -> bool {
        self.root == other.root
    }

    pub fn verifiable(&self) -> bool {
        [&self.root, &self.control, &self.store]
            .iter()
            .all(|id| id.starts_with("born:"))
    }
}

/// The identity and storage choice captured when the account registered this checkout.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Checkout {
    pub id: Uuid,
    pub source: PathBuf,
    pub label: String,
    pub project_id: String,
    pub role: Role,
    pub vcs: String,
    pub identity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<RepositoryId>,
    // A choice at registration, never a path from a project's manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_home: Option<PathBuf>,
}

impl Checkout {
    pub fn validate(&self) -> Result<()> {
        let id = self.id;
        ensure!(!id.is_nil(), "invalid workspace identity");
        ensure!(
            self.identity.starts_with("born:")
                && self
                    .repository
                    .as_ref()
                    .is_none_or(RepositoryId::verifiable),
            "checkout_unverifiable: workspace {id} requires directory creation times for the checkout and repository"
        );
        ensure!(
            checkout_identity(&self.source)
                .with_context(|| format!("checkout_unavailable: inspect parcela -w {id} status"))?
                == self.identity,
            "checkout_replaced: inspect parcela -w {id} status before using this path"
        );
        let repo = Repository::locate(&self.source)?;
        ensure!(
            self.vcs == repo.vcs && self.repository == repo.identity,
            "repository_changed: cannot verify the original {} checkout for {id}",
            self.vcs
        );
        Ok(())
    }

    pub fn resource(&self) -> Workspace {
        Workspace {
            checkout: self.clone(),
            generation: 0,
        }
    }
}

/// Carry the original checkout proof into each launch. Only the edge
/// allocation supplies a running generation, endpoints and public names.
#[derive(Clone, Debug)]
pub struct Workspace {
    pub(crate) checkout: Checkout,
    pub(crate) generation: i64,
}

impl Workspace {
    pub(crate) fn verified(&self) -> Result<&Checkout> {
        self.checkout.validate()?;
        Ok(&self.checkout)
    }

    #[cfg(test)]
    pub(crate) fn fixture(
        id: Uuid,
        source: PathBuf,
        project_id: &str,
        role: Role,
        label: &str,
        generation: i64,
    ) -> Result<Self> {
        let source = source.canonicalize()?;
        let repo = Repository::locate(&source)?;
        Ok(Self {
            checkout: Checkout {
                id,
                project_id: project_id.into(),
                role,
                label: label.into(),
                identity: checkout_identity(&source)?,
                repository: repo.identity,
                vcs: repo.vcs.to_owned(),
                data_home: None,
                source,
            },
            generation,
        })
    }

    #[cfg(test)]
    pub(crate) fn repin(self) -> Result<Self> {
        let c = self.checkout;
        Self::fixture(
            c.id,
            c.source,
            &c.project_id,
            c.role,
            &c.label,
            self.generation,
        )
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

pub(super) fn pointer(path: &Path, prefix: &str) -> Result<PathBuf> {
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
