//! Derive two private views of one administrator selection. No credentials
//! enter the installation journal. Only their owning role reads each view.
use super::{files, journal::Deployment};
use crate::{
    machine::policy::{
        Machine, Review, digest,
        review::{DIR, MAX_BYTES, PEERS, SETTINGS},
    },
    review::{
        control::device::{self, Allowed},
        provision::Settings,
    },
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{os::unix::fs::MetadataExt, path::Path};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "Review"))]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    /// Enabled login whose dashboard links to the inbox.
    pub owner: String,
    /// Exact private hostname for sign-in and the trusted review site.
    control: String,
    // Only the isolated VM fixture can opt into a preview wildcard.
    #[cfg_attr(test, schemars(skip))]
    #[serde(skip_serializing_if = "Option::is_none")]
    zone: Option<String>,
    /// Map each permitted stable node ID to its numeric tailnet user ID.
    #[cfg_attr(test, schemars(extend("minProperties" = 1, "maxProperties" = 32)))]
    peers: Allowed,
    /// Read-only GitHub App policy. Supply credentials separately to the review service.
    github: Settings,
}

impl Selection {
    fn documents(&self) -> Result<[(String, &'static str); 2]> {
        device::validate(&self.peers)?;
        ensure!(
            self.github.execution.is_none() || Review::VM_BUILD,
            "installed reviews support only the read-only inbox"
        );
        ensure!(
            self.zone.is_some() == self.github.execution.is_some(),
            "supply a separate preview zone only with explicit VM execution"
        );
        let peers = serde_json::to_string(&self.peers)?;
        let github = serde_json::to_string(&self.github)?;
        ensure!(
            peers.len() <= MAX_BYTES && github.len() <= MAX_BYTES,
            "review policy too large"
        );
        Ok([(peers, PEERS), (github, SETTINGS)])
    }

    pub(super) fn resolve(
        &self,
        machine: &Machine,
        account: Uuid,
        uid: u32,
        same_device: bool,
    ) -> Result<Review> {
        let [(peers, _), (settings, _)] = self.documents()?;
        let old = machine.review();
        ensure!(
            old.is_none_or(|previous| previous.uid == uid),
            "disable reviews before changing the service UID"
        );
        let mut review = Review {
            uid,
            account,
            control: self.control.clone(),
            preview_zone: self.zone.clone(),
            grant: old.map_or_else(Uuid::new_v4, |previous| previous.grant),
            peers_sha256: digest(peers.as_bytes()),
            settings_sha256: digest(settings.as_bytes()),
        };
        if !same_device || old.is_some_and(|previous| *previous != review) {
            review.grant = Uuid::new_v4();
        }
        self.github.validate(&review.assignment(machine))?;
        Ok(review)
    }
}

pub(super) fn check_retired_group(
    machine: &Machine,
    retired: &std::collections::BTreeSet<u32>,
) -> Result<()> {
    ensure!(
        machine
            .review()
            .is_none_or(|site| !retired.contains(&site.uid)),
        "review service GID held by a retired account, select an unused GID or reboot"
    );
    Ok(())
}

fn pin<'a>(machine: &'a Machine, path: &str) -> Option<(&'a str, u32)> {
    let review = machine.review()?;
    Some(if path == PEERS {
        (&review.peers_sha256, machine.edge_uid)
    } else {
        (&review.settings_sha256, review.uid)
    })
}

/// On replay either the previous or the journaled new file may exist.
/// Never adopt a file from before the installation or another role.
pub(super) fn preflight(
    owned: &[Deployment],
    next: Option<&Machine>,
    selection: Option<&Selection>,
) -> Result<bool> {
    if next.and_then(Machine::review).is_none()
        && owned.iter().all(|old| old.machine.review().is_none())
    {
        return Ok(true);
    }
    let mut complete = true;
    for name in [PEERS, SETTINGS] {
        let path = Path::new(name);
        let expected = next.and_then(|m| pin(m, name));
        let Some(meta) = files::inspect(path)? else {
            ensure!(
                expected.is_none() || selection.is_some(),
                "missing review document, supply the complete policy"
            );
            complete &= expected.is_none();
            continue;
        };
        let body = crate::machine::policy::read_admin(path)?;
        let hash = digest(body.as_bytes());
        let actual = (hash.as_str(), meta.gid());
        ensure!(
            meta.mode() & 0o7777 == 0o440
                && owned
                    .iter()
                    .any(|old| pin(&old.machine, name) == Some(actual)),
            "unrecognized review document at {name}"
        );
        complete &= expected == Some(actual);
    }
    Ok(complete)
}

pub(super) fn report(
    out: &mut serde_json::Value,
    previous: Option<&Machine>,
    next: Option<&Machine>,
) {
    use serde_json::json;
    let selected = next.and_then(Machine::review);
    let Some(site) = selected.or_else(|| previous.and_then(Machine::review)) else {
        return;
    };
    let paths = out["files"].as_array_mut().expect("installation files");
    paths.extend([json!(PEERS), json!(SETTINGS)]);
    out["review"] = json!({
        "uid":site.uid,"inbox":selected.is_some(),"execution":selected.is_some_and(Review::execution_enabled),
        "ready":null, "site":format!("https://{}/",site.control),
        "next":if selected.is_some(){"Check the private site from an assigned device. Sign in to verify GitHub access."}
            else {"The review site will be withdrawn. Review the retained account and credentials separately."}
    });
    if previous
        .and_then(Machine::review)
        .is_some_and(Review::execution_enabled)
        && !selected.is_some_and(Review::execution_enabled)
    {
        out["retained"]
            .as_array_mut()
            .expect("retention list")
            .extend([
                json!("/var/lib/parcela/review/budget"),
                json!("/opt/parcela/review"),
            ]);
    }
    if selected.is_none() {
        out["retained"]
            .as_array_mut()
            .expect("retention list")
            .extend([
                json!("parcela-review account"),
                json!("/var/lib/parcela/review/credentials"),
            ]);
    }
}

pub(super) fn apply(
    previous: Option<&Machine>,
    next: Option<&Machine>,
    selection: Option<&Selection>,
) -> Result<()> {
    if let Some(machine) = next.filter(|m| m.review().is_some()) {
        if let Some(plan) = selection {
            files::parents(Path::new(DIR))?;
            for (text, name) in plan.documents()? {
                let (expected, group) = pin(machine, name).expect("review enabled");
                ensure!(digest(text.as_bytes()) == expected, "review policy changed");
                files::write(Path::new(name), &text, 0o440, group)?;
            }
        }
        let review = machine.review().expect("review enabled");
        review.peers(machine.edge_uid)?;
        review.settings()?.validate(&review.assignment(machine))?;
    } else if previous.and_then(Machine::review).is_some() {
        for path in [PEERS, SETTINGS] {
            files::remove(Path::new(path))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
