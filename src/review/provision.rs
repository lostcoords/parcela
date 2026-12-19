//! Administrator-provisioned inputs for the dedicated Linux review service.
//! Only nonsecret policy crosses the configuration boundary. The service
//! opens its own credentials and optional, independently pinned runtime.
#[cfg(test)]
mod tests;

use super::{
    authority::{GitHubApp, Policy},
    budget::Budget,
    control::{Assignment, Endpoint, Execution},
    installation::Installation,
    sandbox::Runtime,
    source::{MAX_MANIFEST_BYTES, Manifest, digest},
};
use crate::{
    machine::policy::{admin_directory, admin_file},
    state::private,
};
use anyhow::{Result, anyhow, ensure};
use rustls::pki_types::{PrivateKeyDer, pem::PemObject};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs::File, io::Read, path::Path, time::Duration};
use zeroize::Zeroizing;

const STATE: &str = "/var/lib/parcela/review";
const ASSETS: &str = "/opt/parcela/review";
const INVALID: &str = "invalid GitHub App credential";

#[cfg(test)]
const MAX_GITHUB_ID: u64 = (1 << 53) - 1;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "GitHub"))]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// GitHub App client ID.
    #[cfg_attr(test, schemars(regex(pattern = "^[a-zA-Z0-9]{1,128}$")))]
    pub client_id: String,
    /// GitHub's numeric App installation ID, independent of the machine UUID.
    #[cfg_attr(test, schemars(range(min = 1, max = MAX_GITHUB_ID)))]
    pub installation: u64,
    /// Numeric ID of the repository.
    #[cfg_attr(test, schemars(range(min = 1, max = MAX_GITHUB_ID)))]
    pub repository: u64,
    /// Repository name in owner/repository form.
    pub slug: String,
    /// Numeric GitHub account IDs of permitted pull request authors.
    #[cfg_attr(
        test,
        schemars(length(min = 1), inner(range(min = 1, max = MAX_GITHUB_ID)))
    )]
    pub authors: BTreeSet<u64>,
    /// Numeric GitHub account IDs of permitted reviewers.
    #[cfg_attr(
        test,
        schemars(length(min = 1), inner(range(min = 1, max = MAX_GITHUB_ID)))
    )]
    pub reviewers: BTreeSet<u64>,
    #[cfg_attr(test, schemars(skip))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution: Option<ExecutionSettings>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionSettings {
    /// Persisted separately from the database under administrator control.
    pub budget_id: uuid::Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recover_after_reboot: Option<uuid::Uuid>,
    pub manifest_sha256: String,
    pub emulator_sha256: String,
    pub max_lifetime_seconds: u64,
}

pub struct Loaded {
    pub policy: Policy,
    pub github: GitHubApp,
    pub app: Installation,
    /// Available independently of the VM, only after checking the policy pin.
    pub(super) maintenance: Option<Maintenance>,
    pub execution: Option<Execution>,
    /// None for both a healthy runtime and an intentionally read-only inbox.
    pub execution_issue: Option<ExecutionIssue>,
}

pub(super) struct Maintenance {
    pub budget: Budget,
    pub recover_after_reboot: Option<uuid::Uuid>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionIssue {
    Limits,
    Budget,
    Image,
    Runtime,
}

impl std::fmt::Display for ExecutionIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Limits => "review resource limits unavailable",
            Self::Budget => "review budget unavailable",
            Self::Image => "trusted review image unavailable",
            Self::Runtime => "review runtime unavailable",
        })
    }
}

impl Settings {
    /// Check nonsecret enrollment before asking the service to open any files.
    pub fn validate(&self, assignment: &Assignment) -> Result<()> {
        self.policy(assignment).map(|_| ())
    }

    fn policy(&self, assignment: &Assignment) -> Result<Policy> {
        Endpoint::new(assignment.clone())?;
        let policy = Policy {
            account: assignment.account,
            control: assignment.control.clone(),
            client_id: self.client_id.clone(),
            repository: self.repository,
            slug: self.slug.clone(),
            authors: self.authors.clone(),
            reviewers: self.reviewers.clone(),
        };
        policy.validate(false)?;
        ensure!(
            [self.installation, self.repository]
                .into_iter()
                .chain(self.authors.iter().chain(&self.reviewers).copied())
                .all(|id| (1..1 << 53).contains(&id)),
            "invalid GitHub App policy ID"
        );
        if let Some(vm) = &self.execution {
            ensure!(
                !vm.budget_id.is_nil()
                    && vm.recover_after_reboot.is_none_or(|run| !run.is_nil())
                    && digest(&vm.manifest_sha256, 64)
                    && digest(&vm.emulator_sha256, 64)
                    && (1..=300).contains(&vm.max_lifetime_seconds),
                "invalid review execution policy"
            );
        }
        Ok(policy)
    }

    pub fn load(self, assignment: &Assignment) -> Result<Loaded> {
        let policy = self.policy(assignment)?;
        Runtime::check_service_identity(assignment.review_uid)?;
        // Both private subdirectories are direct children of this protected
        // parent. Neither client creation nor an inbox refresh provisions it.
        let state = Path::new(STATE);
        admin_directory(state)?;
        self.open(policy, assignment.review_uid, state, Path::new(ASSETS))
    }

    fn open(self, policy: Policy, uid: u32, state: &Path, assets: &Path) -> Result<Loaded> {
        let credentials = state.join("credentials");
        let secret = bounded(
            private::credential(&credentials.join("client.secret"))?,
            1026,
        )?;
        let secret = std::str::from_utf8(&secret).map_err(|_| anyhow!(INVALID))?;
        let secret = secret
            .strip_suffix("\r\n")
            .or_else(|| secret.strip_suffix('\n'))
            .unwrap_or(secret);
        let github = GitHubApp::new(&policy, secret.to_owned())?;
        let pem = bounded(private::credential(&credentials.join("github.pem"))?, 16384)?;
        let app = Installation::new(&policy, self.installation, signing_key(&pem)?)?;
        let mut loaded = Loaded {
            policy,
            github,
            app,
            maintenance: None,
            execution: None,
            execution_issue: None,
        };
        let Some(vm) = self.execution else {
            return Ok(loaded);
        };
        let Ok(budget) = Budget::validate_pinned(&state.join("budget"), vm.budget_id) else {
            loaded.execution_issue = Some(ExecutionIssue::Budget);
            return Ok(loaded);
        };
        loaded.maintenance = Some(Maintenance {
            budget: budget.clone(),
            recover_after_reboot: vm.recover_after_reboot,
        });
        match vm.open(&loaded.policy, uid, assets, budget) {
            Ok(execution) => loaded.execution = Some(execution),
            Err(issue) => loaded.execution_issue = Some(issue),
        }
        Ok(loaded)
    }
}

fn bounded(file: File, limit: usize) -> Result<Zeroizing<Vec<u8>>> {
    let len = file.metadata()?.len();
    ensure!(
        (1..=limit as u64).contains(&len),
        "invalid review file size"
    );
    let mut data = Zeroizing::new(Vec::with_capacity(limit + 1));
    file.take(limit as u64 + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 == len, "review file changed");
    Ok(data)
}

fn signing_key(pem: &[u8]) -> Result<PrivateKeyDer<'static>> {
    // The PEM decoder normally skips unrelated material. Require exactly
    // one unencrypted PKCS#1 or PKCS#8 key, including on credential rotation.
    let mut lines = std::str::from_utf8(pem)
        .map_err(|_| anyhow!(INVALID))?
        .lines();
    ensure!(
        matches!(
            (lines.next(), lines.next_back()),
            (
                Some("-----BEGIN PRIVATE KEY-----"),
                Some("-----END PRIVATE KEY-----")
            ) | (
                Some("-----BEGIN RSA PRIVATE KEY-----"),
                Some("-----END RSA PRIVATE KEY-----")
            )
        ) && lines.all(|line| !line.is_empty() && !line.contains('-')),
        INVALID
    );
    PrivateKeyDer::from_pem_slice(pem).map_err(|_| anyhow!(INVALID))
}

impl ExecutionSettings {
    fn open(
        self,
        policy: &Policy,
        uid: u32,
        assets: &Path,
        budget: Budget,
    ) -> Result<Execution, ExecutionIssue> {
        let (manifest, kernel, initrd) = self
            .images(policy, |name| admin_file(&assets.join(name)))
            .map_err(|_| ExecutionIssue::Image)?;
        let runtime = self
            .runtime(uid, &assets.join("runtime"))
            .map_err(|_| ExecutionIssue::Runtime)?;
        runtime.probe().map_err(|_| ExecutionIssue::Runtime)?;
        Ok(Execution {
            budget,
            runtime,
            manifest,
            kernel,
            initrd,
        })
    }

    fn images(
        &self,
        policy: &Policy,
        open: impl Fn(&str) -> Result<File>,
    ) -> Result<(Manifest, File, File)> {
        let bytes = bounded(open("manifest.json")?, MAX_MANIFEST_BYTES)?;
        let manifest = Manifest::verify(&bytes, &self.manifest_sha256)?;
        ensure!(manifest.covers(policy), "wrong review image scope");
        let kernel = open("kernel")?;
        let initrd = open("initrd")?;
        manifest.check_images(&kernel, &initrd)?;
        Ok((manifest, kernel, initrd))
    }

    fn runtime(&self, uid: u32, prefix: &Path) -> Result<Runtime> {
        admin_file(&prefix.join("bin/qemu-system-x86_64"))?;
        admin_directory(&prefix.join("lib"))?;
        admin_directory(&prefix.join("share/qemu"))?;
        Runtime::open(
            uid,
            prefix,
            &self.emulator_sha256,
            Duration::from_secs(self.max_lifetime_seconds),
        )
    }
}
