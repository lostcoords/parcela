//! The root-only journal is written before creating any identities. It
//! distinguishes a safe retry from an attempt to adopt an unrelated job,
//! service, binary or account. Only pending enrollments need plaintext.
use super::{
    Install,
    files::{self, RECEIPT},
    identities::{Identities, Roles},
    plan::Request,
    policy::*,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, os::unix::fs::MetadataExt, path::Path};
use uuid::Uuid;

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deployment {
    pub machine: Machine,
    pub sha256: String,
    pub fingerprint: String,
}

#[derive(Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub request: Option<Request>,
    pub next: Option<Deployment>,
    pub proofs: BTreeMap<Uuid, String>,
}

#[derive(Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    pub schema: u32,
    pub roles: Roles,
    pub installed: Option<Deployment>,
    pub pending: Option<Change>,
}

impl Journal {
    pub fn read() -> Result<Option<Self>> {
        let path = Path::new(RECEIPT);
        let Some(metadata) = files::inspect(path)? else {
            return Ok(None);
        };
        ensure!(
            metadata.mode() & 0o7777 == 0o600,
            "unsafe installation journal"
        );
        let state: Self =
            serde_json::from_str(&read_admin(path)?).context("invalid installation journal")?;
        ensure!(
            state.schema == 1 && !state.roles.owner.is_nil(),
            "unknown installation journal"
        );
        for item in state.owned() {
            item.machine.validate()?;
            ensure!(
                item.machine.edge_uid == state.roles.edge
                    && item.machine.issuer_uid == state.roles.issuer
                    && item.sha256.len() == 64
                    && (item.fingerprint.is_empty()
                        || item.fingerprint.len() == 64
                            && item
                                .fingerprint
                                .as_bytes()
                                .iter()
                                .all(u8::is_ascii_hexdigit)),
                "inconsistent installation metadata"
            );
        }
        Ok(Some(state))
    }

    pub fn owned(&self) -> impl Iterator<Item = &Deployment> {
        self.installed
            .iter()
            .chain(self.pending.iter().filter_map(|p| p.next.as_ref()))
    }

    pub fn save(&self) -> Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        ensure!(
            text.len() <= 1_048_576,
            "installation journal exceeds 1 MiB"
        );
        files::write(Path::new(RECEIPT), &text, 0o600, 0)
    }

    pub fn begin(
        &mut self,
        opts: Option<&Install>,
        ids: &mut Identities,
        sha256: &str,
    ) -> Result<()> {
        let current = self.installed.as_ref().map(|i| &i.machine);
        let request = opts.map(|o| Request::from_args(o, current)).transpose()?;
        if let Some(change) = &self.pending {
            ensure!(
                request == change.request
                    || change.request.is_some() && request.as_ref().is_some_and(Request::empty),
                "finish the pending {} first",
                if change.request.is_some() {
                    "install"
                } else {
                    "uninstall"
                }
            );
            ensure!(
                change
                    .next
                    .as_ref()
                    .is_none_or(|item| item.sha256 == sha256),
                "resume with the same staged administrator executable"
            );
            return Ok(());
        }
        let mut proofs = BTreeMap::new();
        let next = if let Some(selected) = &request {
            let (machine, tokens) = selected.apply(self.roles, ids, current)?;
            proofs = tokens;
            Some(Deployment {
                machine,
                sha256: sha256.into(),
                fingerprint: self
                    .installed
                    .as_ref()
                    .map(|i| i.fingerprint.clone())
                    .unwrap_or_default(),
            })
        } else {
            None
        };
        self.pending = Some(Change {
            request,
            next,
            proofs,
        });
        Ok(())
    }
}
