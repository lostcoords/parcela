//! Verified, inert inputs for the private review broker. The only source
//! interface is a bounded Git object reader. No local repository, executable,
//! ref, environment lookup or host extraction path is involved.
mod git;
mod github;
#[cfg(test)]
pub(in crate::review) use github::probe;
mod sealed;
#[cfg(test)]
mod tests;

use super::{
    authority::{Authority, GitHub, Inputs, Launch},
    budget::Reservation,
};
use crate::project::config::dns_label;
use anyhow::{Result, ensure};
pub use git::bundle::{MAX_BUNDLE, Record, records};
pub use git::{Kind, Object, Objects, Request};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::File;
use uuid::Uuid;

const INVALID: &str = "invalid trusted review manifest";
const CHANGED: &str = "review source or image changed";
pub(super) const MAX_MANIFEST_BYTES: usize = 8192;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    bytes: u64,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    version: u8,
    account: Uuid,
    repository: u64,
    slug: String,
    scope: String,
    root: String,
    recipe: String,
    kernel: Artifact,
    initrd: Artifact,
}

/// Administrator-pinned, independent of the pull request. The recipe is a
/// fixed identifier in the trusted initrd. It cannot supply a shell command.
pub struct Manifest {
    policy: Policy,
    inputs: Inputs,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

pub(super) fn digest(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && !value.bytes().all(|b| b == b'0')
}

impl Manifest {
    /// The expected digest comes from trusted provisioning, never from
    /// the object transport, the browser, or the manifest itself.
    pub fn verify(bytes: &[u8], expected: &str) -> Result<Self> {
        ensure!(
            bytes.len() <= MAX_MANIFEST_BYTES && sha256(bytes) == expected,
            INVALID
        );
        let policy: Policy = serde_json::from_slice(bytes).map_err(|_| anyhow::anyhow!(INVALID))?;
        ensure!(
            policy.version == 1
                && !policy.account.is_nil()
                && policy.repository > 0
                && policy.slug.split_once('/').is_some_and(|(owner, repo)| {
                    [owner, repo].iter().all(|v| {
                        (1..=100).contains(&v.len())
                            && !matches!(*v, "." | "..")
                            && v.bytes().all(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')
                            })
                    })
                })
                && dns_label(&policy.scope).is_ok()
                && dns_label(&policy.recipe).is_ok()
                && git::valid_root(&policy.root)
                && (1..=(32 << 20)).contains(&policy.kernel.bytes)
                && (1..=(384 << 20)).contains(&policy.initrd.bytes)
                && digest(&policy.kernel.sha256, 64)
                && digest(&policy.initrd.sha256, 64),
            INVALID
        );
        let inputs = Inputs {
            scope: policy.scope.clone(),
            image: expected.to_owned(),
        };
        Ok(Self { policy, inputs })
    }

    /// Pass these exact inputs to inspect and confirm. Show the trusted
    /// source root and offline recipe alongside the approved revision.
    #[cfg(feature = "private-ingress")]
    pub(super) fn covers(&self, policy: &super::authority::Policy) -> bool {
        self.policy.account == policy.account
            && self.policy.repository == policy.repository
            && self.policy.slug.eq_ignore_ascii_case(&policy.slug)
    }

    /// Preflight without allocating guest storage. Preparation independently
    /// checks the sealed copies before exporting any reviewed source.
    #[cfg(feature = "private-ingress")]
    pub(super) fn check_images(&self, kernel: &File, initrd: &File) -> Result<()> {
        for (file, pin) in [(kernel, &self.policy.kernel), (initrd, &self.policy.initrd)] {
            sealed::verify(file, pin.bytes, &pin.sha256, || Ok(()))?;
        }
        Ok(())
    }

    pub fn inputs(&self) -> &Inputs {
        &self.inputs
    }

    pub fn root(&self) -> &str {
        &self.policy.root
    }

    pub fn recipe(&self) -> &str {
        &self.policy.recipe
    }

    fn check(&self, launch: &Launch, slot: &Reservation) -> Result<()> {
        let approved = slot.reserved()?;
        let details = launch.details();
        ensure!(
            self.inputs == details.inputs
                && self.policy.repository == details.repository
                && self.policy.slug.eq_ignore_ascii_case(&details.slug)
                && approved.run == launch.run()
                && approved.confirm_by == launch.confirm_by()
                && approved.account == self.policy.account
                && approved.repository == details.repository
                && approved.pull == details.pull
                && approved.actor == details.actor
                && approved.head == details.head
                && approved.base == details.base
                && approved.image == self.inputs.image,
            CHANGED
        );
        launch.preparing(self.policy.account)
    }

    /// Copy from trusted, pre-opened regular files. Only the broker supplies
    /// these handles. Acquire the installation reservation before doing I/O.
    pub fn prepare<'a>(
        &'a self,
        launch: &'a mut Launch,
        slot: &'a mut Reservation,
        kernel: &File,
        initrd: &File,
        objects: &mut impl Objects,
    ) -> Result<Prepared<'a>> {
        self.check(launch, slot)?;
        let active = || launch.preparing(self.policy.account);
        let kernel = sealed::image(kernel, &self.policy.kernel, active)?;
        let initrd = sealed::image(initrd, &self.policy.initrd, active)?;
        let export = git::export(objects, &self.policy, launch)?;
        let hash = sha256(&export.bytes);
        let source = sealed::source(&export.bytes, &hash)?;
        self.check(launch, slot)?;
        let verified = Snapshot {
            run: launch.run(),
            repository: self.policy.repository,
            head: launch.details().head.clone(),
            base: launch.details().base.clone(),
            scope: self.inputs.scope.clone(),
            root: self.policy.root.clone(),
            tree: export.tree,
            image: self.inputs.image.clone(),
            sha256: hash,
            files: export.files,
            bytes: export.bytes.len(),
            recipe: self.policy.recipe.clone(),
        };
        Ok(Prepared {
            manifest: self,
            launch,
            slot,
            boot: Boot {
                kernel,
                initrd,
                source,
                verified,
            },
        })
    }
}

/// Broker-side provenance. The descriptor contains only approved file
/// records. Keep these details out of logs and out of application data.
pub struct Snapshot {
    pub run: Uuid,
    pub repository: u64,
    pub head: String,
    pub base: String,
    pub scope: String,
    pub root: String,
    pub tree: String,
    pub image: String,
    pub sha256: String,
    pub files: usize,
    pub bytes: usize,
    pub recipe: String,
}

/// Staging borrows the exact reservation and launch until the handoff.
/// No descriptor is accessible to the caller while approval is pending.
#[must_use]
pub struct Prepared<'a> {
    manifest: &'a Manifest,
    launch: &'a mut Launch,
    slot: &'a mut Reservation,
    boot: Boot,
}

impl<'a> Prepared<'a> {
    /// Repeat the provider check while the reservation is still cancellable.
    /// No handles are visible until the broker commits to a possible spawn.
    pub fn before_boot<G: GitHub>(
        self,
        authority: &Authority<G>,
        peer: Uuid,
    ) -> Result<Authorized<'a>> {
        self.manifest.check(self.launch, self.slot)?;
        authority.before_boot(self.launch, peer, self.manifest.inputs())?;
        Ok(Authorized {
            launch: self.launch,
            slot: self.slot,
            boot: self.boot,
        })
    }
}

/// The original launch and reservation stay borrowed across the handoff.
/// Dropping this value discards the inputs without recording a start.
#[must_use]
pub struct Authorized<'a> {
    launch: &'a Launch,
    slot: &'a mut Reservation,
    boot: Boot,
}

impl Authorized<'_> {
    pub fn decision(&self) -> &Launch {
        self.launch
    }

    /// Check both sides of the durable boundary. Expiry or revocation
    /// during the write leaves a possible spawn on record for recovery.
    pub fn start(self) -> Result<Boot> {
        self.slot.reserved()?;
        let active = || {
            ensure!(self.launch.can_spawn(), "review boot expired or revoked");
            anyhow::Ok(())
        };
        active()?;
        self.slot.starting()?;
        active()?;
        Ok(self.boot)
    }
}

/// Read-only, sealed, close-on-exec handles for one broker-owned launch.
/// The caller is responsible for the explicit guest descriptor allowlist.
#[must_use]
pub struct Boot {
    kernel: File,
    initrd: File,
    source: File,
    verified: Snapshot,
}

impl Boot {
    pub fn snapshot(&self) -> &Snapshot {
        &self.verified
    }
    pub fn kernel(&self) -> &File {
        &self.kernel
    }
    pub fn initrd(&self) -> &File {
        &self.initrd
    }
    pub fn source(&self) -> &File {
        &self.source
    }
}
