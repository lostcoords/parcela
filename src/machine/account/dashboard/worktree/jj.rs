//! The owner dashboard may branch from the recorded working-copy commit.
//! No command run in the source workspace can snapshot edits.
use super::{Checkout, Repository, Sibling, digest, verified_sibling};
use crate::{
    process,
    project::{checkout::sibling_directory, config, discovery},
    state::workspace::checkout_identity,
};
use anyhow::{Context, Result, ensure};
use discovery::DashboardJj;
use std::{
    collections::HashSet,
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub(super) struct JjSibling {
    pub directory: PathBuf,
    pub workspace: String,
    pub commit: String,
    pub fingerprint: String,
}

fn recorded(session: &DashboardJj<'_>) -> Result<Command> {
    let mut command = session.command()?;
    command.args(["--ignore-working-copy", "--at-op=@"]);
    Ok(command)
}

fn run(command: &mut Command) -> Result<String> {
    let output = process::capture(command, Duration::from_secs(60), config::MANIFEST_LIMIT)?;
    ensure!(output.status.success(), "jj operation unavailable");
    Ok(String::from_utf8(output.stdout)?)
}

// A concrete operation ID reads the recorded repository state without
// snapshotting the source. The symbolic head (@) is writable. jj 0.47 also
// requires workspace add to be able to populate the new working copy.
fn operation(session: &DashboardJj<'_>) -> Result<String> {
    let id = run(recorded(session)?.args([
        "op",
        "log",
        "--limit",
        "1",
        "--no-graph",
        "--template",
        "id",
    ]))?;
    ensure!(
        id.len() == 128 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid jj operation"
    );
    Ok(id)
}

fn inventory(session: &DashboardJj<'_>) -> Result<Vec<discovery::Checkout>> {
    let inventory = session.inventory()?;
    let mut roots = HashSet::new();
    ensure!(
        !inventory.incomplete
            && inventory
                .entries
                .iter()
                .all(|entry| roots.insert(&entry.source)),
        "incomplete jj inventory"
    );
    Ok(inventory.entries)
}

fn available(
    session: &DashboardJj<'_>,
    directory: &Path,
    name: &str,
) -> Result<Vec<discovery::Checkout>> {
    let entries = inventory(session)?;
    ensure!(
        !entries
            .iter()
            .any(|row| row.name.as_deref() == Some(name) || row.source == directory),
        "jj workspace already exists"
    );
    Ok(entries)
}

impl JjSibling {
    pub fn review(source: &Checkout, name: &str, registered: &[PathBuf]) -> Result<Self> {
        let directory = sibling_directory(&source.source, name, registered)?;
        let root = Repository::locate(&source.source)?.root;
        let session = DashboardJj::new(root)?;
        let entries = available(&session, &directory, name)?;
        let current = entries
            .into_iter()
            .find(|row| row.source == root)
            .context("missing jj workspace")?;
        let workspace = current.name.context("missing jj name")?;
        let commit = current.jj_commit.context("missing jj commit")?;

        // A file path may name a directory, a symlink or conflict. Check its
        // type first and override repository templates when reading its bytes.
        let file = source.source.join("parcela.yaml");
        let kind = run(recorded(&session)?
            .args([
                "file",
                "list",
                "--template",
                r#"self.file_type() ++ " " ++ self.path()"#,
                "--revision",
                &commit,
                "--",
            ])
            .arg(&file))?;
        ensure!(
            kind == format!("file {}", file.strip_prefix(root)?.display()),
            "missing regular jj manifest"
        );
        let document = run(recorded(&session)?
            .args([
                "file",
                "show",
                "--template",
                "",
                "--revision",
                &commit,
                "--",
            ])
            .arg(&file))?;
        ensure!(
            config::Manifest::parse_native(&document)?.project.id == source.project_id,
            "recorded jj project changed"
        );
        Ok(Self {
            directory,
            workspace,
            commit,
            fingerprint: digest(document.as_bytes()),
        })
    }

    pub fn create(self, source: &Checkout, name: &str, home: Option<PathBuf>) -> Result<Sibling> {
        source.validate()?;
        let repo = Repository::locate(&source.source)?;
        let root = repo.root;
        let destination = &self.directory;
        ensure!(
            sibling_directory(&source.source, name, &[])? == *destination,
            "checkout parent changed"
        );
        let session = DashboardJj::new(root)?;
        let operation_id = operation(&session)?;
        self.check_source(&available(&session, destination, name)?, root)?;
        ensure!(operation(&session)? == operation_id, "jj operation changed");
        fs::DirBuilder::new().mode(0o700).create(destination)?;
        let identity = checkout_identity(destination)?;
        run(session
            .command()?
            .args([
                "--at-op",
                &operation_id,
                "workspace",
                "add",
                "--no-colocate",
                "--sparse-patterns",
                "full",
                "--revision",
                &self.commit,
                "--name",
                name,
                "--",
            ])
            .arg(destination))?;

        source.validate()?;
        let linked = Repository::locate(destination)?;
        ensure!(
            checkout_identity(destination)? == identity
                && linked.root == destination
                && linked.linked
                && repo.includes(&linked),
            "wrong jj repository"
        );
        self.check_child(&session, name)?;
        let relative = source.source.strip_prefix(root)?;
        let mut path = destination.clone();
        if !relative.as_os_str().is_empty() {
            path.push(relative);
        }
        let sibling = verified_sibling(source, &path, Some(name), None, home)?;
        ensure!(
            sibling.fingerprint == self.fingerprint,
            "jj manifest changed"
        );
        Ok(sibling)
    }

    fn check_source(&self, entries: &[discovery::Checkout], root: &Path) -> Result<()> {
        ensure!(
            entries.iter().any(|entry| entry.source == root
                && entry.name.as_ref() == Some(&self.workspace)
                && entry.jj_commit.as_ref() == Some(&self.commit)),
            "jj working-copy commit changed"
        );
        Ok(())
    }

    fn check_child(&self, session: &DashboardJj<'_>, name: &str) -> Result<()> {
        let entries = inventory(session)?;
        self.check_source(&entries, session.root)?;
        let child = entries
            .into_iter()
            .find(|entry| entry.source == self.directory && entry.name.as_deref() == Some(name))
            .and_then(|entry| entry.jj_commit)
            .context("missing new jj workspace")?;
        let child_session = DashboardJj::new(&self.directory)?;
        let target = run(recorded(&child_session)?.args([
            "log", "--no-graph", "--revision", "@", "--template",
            r#"self.commit_id() ++ " " ++ self.parents().map(|p| p.commit_id()).join(" ") ++ " " ++ self.empty()"#,
        ]))?;
        ensure!(
            child != self.commit && target == format!("{child} {} true", self.commit),
            "unexpected jj checkout parent"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
