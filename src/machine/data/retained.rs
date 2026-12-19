//! Owner-readable inventory for storage outside the current installation.
//! A notice can block setup. It is never a source of commands, credentials,
//! snapshot authority, managed data paths or reusable workspace identity.
use super::{Resource, private};
use crate::machine::policy::digest;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Serialize)]
pub struct Retained {
    pub id: String,
    pub project: String,
    pub source: PathBuf,
    pub data: PathBuf,
    pub external: bool,
}

impl Retained {
    pub(super) fn filename(&self) -> String {
        let ext = if self.external { "retained" } else { "json" };
        format!("~/.local/share/parcela/resources/{}.{ext}", self.id)
    }
}

impl From<Resource> for Retained {
    fn from(record: Resource) -> Self {
        Self {
            id: record.id.to_string(),
            project: record.project,
            source: record.source,
            data: record.data,
            external: false,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: u32,
    project: String,
    source: PathBuf,
    checkout_identity: String,
    data: PathBuf,
}

pub(super) struct Notice {
    record: Record,
    digest: String,
}

impl Notice {
    pub(super) fn read(path: &Path) -> Result<Self> {
        ensure!(
            fs::symlink_metadata(path)?.nlink() == 1,
            "linked retention notice"
        );
        let raw = private::read_bytes(path, 65536)?;
        let digest = digest(&raw);
        ensure!(
            path.file_stem().is_some_and(|name| name == digest.as_str()),
            "retention notice changed, review {}",
            path.display()
        );
        let record: Record = serde_json::from_slice(&raw)?;
        // Never stat the named locations. The source may be gone and the
        // archived data need not even be mounted in this installation.
        let absolute = |p: &Path| {
            p.is_absolute()
                && p.parent().is_some()
                && !p.components().any(|part| part == Component::ParentDir)
        };
        ensure!(
            record.schema == 1
                && !record.project.is_empty()
                && !record.checkout_identity.is_empty()
                && absolute(&record.source)
                && absolute(&record.data),
            "invalid retention notice {}",
            path.display()
        );
        Ok(Self { record, digest })
    }

    pub(super) fn matching(self, source: &Path, identity: &str, project: &str) -> Option<Retained> {
        let record = self.record;
        (record.source == source
            || record.checkout_identity == identity
            || record.project == project)
            .then_some(Retained {
                id: self.digest,
                project: record.project,
                source: record.source,
                data: record.data,
                external: true,
            })
    }
}
