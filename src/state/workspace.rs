//! Checkout pins and local endpoint validation shared by both launch paths.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Primary,
    Preview,
}
impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Preview => "preview",
        }
    }
}

pub(crate) fn checkout_identity(path: &Path) -> Result<String> {
    ensure!(path.canonicalize()? == path, "checkout path was redirected");
    let metadata = fs::symlink_metadata(path)?;
    ensure!(metadata.is_dir(), "checkout must be a directory");
    Ok(crate::state::private::stable_identity(&metadata))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub service: String,
    pub hostname: String,
    pub backend_port: u16,
    pub public_url: String,
}
impl Endpoint {
    pub fn validate(&self) -> Result<()> {
        crate::project::config::dns_label(&self.service)?;
        crate::project::config::dns_label(
            self.hostname
                .strip_suffix(".localhost")
                .context("invalid service hostname")?,
        )?;
        ensure!(
            self.backend_port >= 1024,
            "backend endpoint must be unprivileged"
        );
        let tail = self
            .public_url
            .strip_prefix(&format!("https://{}", self.hostname))
            .context("invalid service URL")?;
        ensure!(
            tail.is_empty()
                || tail
                    .strip_prefix(':')
                    .is_some_and(|port| port.parse::<u16>().is_ok_and(|port| port > 0)),
            "invalid service URL port"
        );
        Ok(())
    }
}
