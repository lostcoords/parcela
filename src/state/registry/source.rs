//! Pin the checkout directory, never a branch or commit (both can change in place).
//! Old registries gain the supplemental table on adoption. Existing owners and
//! read-only callers can still open schema 4 during a rolling CLI upgrade.
use super::{Manifest, Registry, Workspace};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{fs, os::unix::fs::MetadataExt, path::Path, time::UNIX_EPOCH};

fn identity(path: &Path) -> Result<String> {
    ensure!(path.canonicalize()? == path, "checkout path was redirected");
    let metadata = fs::symlink_metadata(path)?;
    ensure!(metadata.is_dir(), "checkout must be a directory");
    // Device numbers can change at reboot. Birth time survives a rename and
    // distinguishes reused inode numbers. Without it we only guard path reuse.
    let inode = metadata.ino();
    Ok(
        match metadata
            .created()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        {
            Some(created) => format!("born:{inode}:{}", created.as_nanos()),
            None => format!("device:{}:{inode}", metadata.dev()),
        },
    )
}

pub(super) fn recordable(db: &Connection, path: &Path) -> Result<String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS checkout_identities (
        environment_id TEXT PRIMARY KEY REFERENCES workspaces(id) ON DELETE CASCADE,
        identity TEXT NOT NULL UNIQUE)",
    )?;
    let identity = identity(path)?;
    let existing: Option<(String, String)> = db
        .query_row(
            "SELECT source, id FROM workspaces JOIN checkout_identities
             ON environment_id=id WHERE identity=?1",
            [&identity],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((source, id)) = existing {
        ensure!(
            Path::new(&source) == path,
            "checkout moved from {source}; stop it and run `parcela register --reconnect {id}` here to keep its data and names"
        );
    }
    Ok(identity)
}

pub(super) fn record(db: &Connection, workspace: &Workspace, identity: String) -> Result<()> {
    db.execute(
        "INSERT INTO checkout_identities VALUES (?1, ?2) ON CONFLICT(environment_id) DO NOTHING",
        params![workspace.id, identity],
    )?;
    check(db, workspace)
}

fn saved(db: &Connection, workspace: &Workspace) -> Result<Option<String>> {
    let tracking: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='checkout_identities')",
        [],
        |row| row.get(0),
    )?;
    if !tracking {
        return Ok(None);
    }
    db.query_row(
        "SELECT identity FROM workspaces LEFT JOIN checkout_identities
         ON environment_id=id WHERE id=?1 AND source=?2",
        params![workspace.id, workspace.source.to_str()],
        |row| row.get(0),
    )
    .context("registration changed; check `parcela status`")
}

pub(super) fn check(db: &Connection, workspace: &Workspace) -> Result<()> {
    let actual = identity(&workspace.source)?;
    ensure!(
        saved(db, workspace)?.is_none_or(|expected| expected == actual),
        "another directory replaced this checkout; refusing to reuse its environment. Run `parcela status` and reconnect the original directory or review `parcela rm --dry-run`"
    );
    Ok(())
}

impl Registry {
    /// Verify the registration still points to the checkout before using its commands or data.
    pub fn check_source(&self, workspace: &Workspace) -> Result<()> {
        check(&self.connection, workspace)
    }

    /// Only an explicit request can bind an existing registration to a new path.
    pub fn reconnect(
        &mut self,
        mut workspace: Workspace,
        source: &Path,
        manifest: &Manifest,
    ) -> Result<Workspace> {
        ensure!(
            workspace.source != source,
            "this path is already registered; use `parcela register`"
        );
        let _locks = self.lock_stopped(&workspace)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expected = saved(&transaction, &workspace)?.context(
            "this registration predates directory tracking; cannot verify the moved checkout",
        )?;
        ensure!(
            expected.starts_with("born:"),
            "cannot verify a move on a filesystem without directory creation times"
        );
        ensure!(
            identity(source)? == expected,
            "this is not the original checkout directory; copies and cross-filesystem moves cannot reconnect"
        );
        ensure!(
            manifest.project.id == workspace.project_id
                && manifest.hostname(workspace.role == super::Role::Primary, &workspace.label)?
                    == workspace.hostname,
            "project or hostname changed; cannot reconnect"
        );
        let path = source
            .to_str()
            .context("non-UTF-8 checkout paths are unsupported")?;
        let changed = transaction
            .execute(
                "UPDATE workspaces SET source=?1 WHERE id=?2 AND source=?3 AND NOT EXISTS
            (SELECT 1 FROM sessions WHERE environment_id=?2 AND status!='stopped')",
                params![path, workspace.id, workspace.source.to_str()],
            )
            .context("destination is already registered")?;
        ensure!(
            changed == 1,
            "registration changed or environment is active; check `parcela status`"
        );
        workspace.source = source.to_owned();
        check(&transaction, &workspace)?;
        transaction.commit()?;
        Ok(workspace)
    }
}
