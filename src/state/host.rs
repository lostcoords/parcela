//! Settings that belong to this machine rather than a project, in
//! `$XDG_CONFIG_HOME/parcela/config.yaml` or `$PARCELA_CONFIG`. `parcela config` edits them.
use crate::{project::config::Manifest, share::Request, state::registry::Role};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    net::Ipv4Addr,
    num::{NonZeroU32, NonZeroU64},
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

/// Every key `parcela config set` accepts.
pub const KEYS: [&str; 29] = [
    "sharing.domains",
    "sharing.previews",
    "sharing.domain_port",
    "sharing.service",
    "sharing.pair_domains",
    "sharing.lan",
    "sharing.lan_alias",
    "sharing.lan_relay",
    "sharing.lan_ip",
    "sharing.tailscale",
    "sharing.tailscale_socket",
    "telemetry",
    "updates",
    "worktrees.directory",
    "limits.environments",
    "ports.backend",
    "proxy.port",
    "proxy.caddy",
    "trust",
    "badge",
    "env.command",
    "github.repository",
    "github.reviewers",
    "github.preview_authors",
    "github.cli",
    "github.token_file",
    "github.inbox_file",
    "github.checks_file",
    "github.review_image",
];

/// Where backend ports come from unless `ports.backend` says otherwise. Below every OS
/// ephemeral range (Linux 32768+, macOS and Windows 49152+), so a process binding port 0 cannot
/// take an allocated port before the backend binds it. It holds no WHATWG bad ports and stays
/// clear of rb-portless's 4000-4999 range.
pub const BACKEND_PORTS: RangeInclusive<u16> = 20000..=29999;

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Host {
    pub sharing: Sharing,
    /// Anonymous usage data; unset means on.
    pub telemetry: Option<bool>,
    /// Daily release checks; unset means on.
    pub updates: Option<bool>,
    pub worktrees: Worktrees,
    pub limits: Limits,
    pub ports: Ports,
    pub proxy: Proxy,
    /// `false`: `up` never offers to trust the CA; `parcela trust` still does.
    pub trust: Option<bool>,
    /// `false`: the proxy stops adding the Parcela badge to app pages.
    pub badge: Option<bool>,
    pub env: Env,
    pub github: Github,
}

/// Account policy for the dashboard inbox. Neither repositories nor reviewers
/// can be supplied by the checkout, a pull request or a browser request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Github {
    pub repository: Option<String>,
    pub reviewers: Vec<NonZeroU64>,
    pub preview_authors: Vec<NonZeroU64>,
    pub review_image: Option<PathBuf>,
    pub cli: Option<PathBuf>,
    pub token_file: Option<PathBuf>,
    pub inbox_file: Option<PathBuf>,
    pub checks_file: Option<PathBuf>,
}

impl Github {
    pub(crate) fn pin(&self) -> Option<(&str, u64)> {
        let (slug, id) = self.repository.as_deref()?.split_once('#')?;
        let id = id.parse::<NonZeroU64>().ok()?;
        crate::project::github::valid_slug(slug).then_some((slug, id.get()))
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.repository.is_none() || self.pin().is_some(),
            "github.repository requires 'owner/repo#123' with the numeric repository ID"
        );
        ensure!(
            self.review_image
                .as_ref()
                .is_none_or(|path| path.is_absolute() && path.file_name().is_some()),
            "github.review_image requires an absolute path to a private directory"
        );
        ensure!(
            self.cli.as_ref().is_none_or(|path| path.is_absolute()),
            "github.cli requires an absolute path to the trusted gh executable"
        );
        ensure!(
            self.token_file
                .as_ref()
                .is_none_or(|path| path.is_absolute() && path.file_name().is_some()),
            "github.token_file requires an absolute path to a private fine-grained token file"
        );
        for (name, file) in [
            ("inbox_file", &self.inbox_file),
            ("checks_file", &self.checks_file),
        ] {
            ensure!(
                file.as_ref()
                    .is_none_or(|path| path.is_absolute() && path.file_name().is_some()),
                "github.{name} requires an absolute path to a private GitHub App configuration"
            );
        }
        Ok(())
    }
}

/// What every process an environment starts sees, beyond what Parcela sets.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Env {
    /// A shell command, run in the checkout, that prints a JSON object of variables to add,
    /// like `mise env --json`.
    pub command: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Proxy {
    /// The proxy's HTTPS port, instead of 1443.
    pub port: Option<u16>,
    /// The Caddy binary, instead of `caddy` on PATH.
    pub caddy: Option<String>,
}

/// Defaults for primary runs, and for previews only when explicitly enabled.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Sharing {
    /// Serve `<name>.<domain>` under each, for front proxies on this machine.
    pub domains: Vec<String>,
    /// Extend saved sharing defaults to preview worktrees.
    pub previews: Option<bool>,
    pub domain_port: Option<u16>,
    pub service: Option<PathBuf>,
    pub pair_domains: Option<bool>,
    /// Also serve `.local` names on the LAN.
    pub lan: Option<bool>,
    pub lan_alias: Option<String>,
    pub lan_relay: Option<bool>,
    /// The LAN address when LAN sharing is on, instead of the detected one.
    pub lan_ip: Option<Ipv4Addr>,
    /// Also serve on the tailnet with `tailscale serve`.
    pub tailscale: Option<bool>,
    /// Select an existing personal tailscaled daemon. Does not enable sharing.
    pub tailscale_socket: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Worktrees {
    /// Where `parcela create` puts new checkouts, as `<directory>/<repository>-<name>`.
    pub directory: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// Maximum number of simultaneous runs in each state directory.
    pub environments: Option<NonZeroU32>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ports {
    /// Backend port range, like `20000-29999`.
    pub backend: Option<String>,
}

impl Sharing {
    pub fn validate(&self) -> Result<()> {
        if let Some(path) = &self.service {
            ensure!(
                path.is_absolute(),
                "sharing.service requires an absolute operator binding path"
            );
            ensure!(
                self.domain_port.is_none() && self.domains.len() <= 1,
                "sharing.service takes one domain and no sharing.domain_port"
            );
        }
        if let Some(socket) = &self.tailscale_socket {
            crate::share::validate_socket_path(socket)?;
        }
        for domain in &self.domains {
            crate::share::domain_name(domain)?;
        }
        ensure!(
            self.lan_relay != Some(true) || self.lan_alias.is_some(),
            "sharing.lan_relay requires sharing.lan_alias"
        );
        if let Some(alias) = &self.lan_alias {
            crate::share::lan::validate_alias(alias)?;
        }
        ensure!(
            self.domain_port.is_none() || !self.domains.is_empty(),
            "sharing.domain_port requires sharing.domains"
        );
        ensure!(
            self.domain_port.is_none_or(|port| port >= 1024),
            "sharing.domain_port must be between 1024 and 65535"
        );
        Ok(())
    }
}

/// The host configuration file, which need not exist.
pub fn path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("PARCELA_CONFIG") {
        ensure!(!path.is_empty(), "PARCELA_CONFIG must not be empty");
        return Ok(path.into());
    }
    let directory = if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
        let path = PathBuf::from(path);
        ensure!(path.is_absolute(), "XDG_CONFIG_HOME must be absolute");
        path
    } else {
        home()?.join(".config")
    };
    Ok(directory.join("parcela/config.yaml"))
}

fn home() -> Result<PathBuf> {
    Ok(std::env::var_os("HOME")
        .context("HOME missing; set PARCELA_CONFIG")?
        .into())
}

/// Serialize read-modify-write cycles across the CLI and dashboard. The
/// configuration itself is replaced by rename, so lock a stable sibling.
pub fn edit_lock(path: &Path) -> Result<super::private::Lock> {
    let parent = path
        .parent()
        .context("config file needs a parent directory")?;
    fs::create_dir_all(parent)?;
    super::private::Lock::acquire(&parent.join(".parcela-config.lock"))
}

impl Host {
    /// This machine's settings.
    pub fn current() -> Result<Self> {
        Self::load(&path()?)
    }

    /// The settings at `path`, or none when it does not exist.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        Self::parse(&text).with_context(|| format!("invalid {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let host: Self = serde_saphyr::from_str(text)?;
        host.validate()?;
        Ok(host)
    }

    fn validate(&self) -> Result<()> {
        self.sharing.validate()?;
        self.github.validate()?;
        if let Some(directory) = &self.worktrees.directory {
            directory_path(directory)?;
        }
        if let Some(range) = &self.ports.backend {
            port_range(range)?;
        }
        if let Some(caddy) = &self.proxy.caddy {
            program(caddy)?;
        }
        ensure!(
            self.proxy.port != Some(0),
            "proxy.port must be between 1 and 65535"
        );
        ensure!(
            self.env
                .command
                .as_deref()
                .is_none_or(|command| !command.trim().is_empty()),
            "env.command must not be empty"
        );
        Ok(())
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let parent = path
            .parent()
            .context("config file needs a parent directory")?;
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        // A secret in env.command must stay private even with a permissive umask.
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(self.to_yaml().as_bytes())?;
        temporary
            .persist(path)
            .with_context(|| format!("write {}", path.display()))?;
        Ok(())
    }

    /// One `key: value` line per set key, grouped under its section. Strings are JSON-quoted,
    /// which YAML reads as double-quoted scalars.
    fn to_yaml(&self) -> String {
        let mut text = String::from("# Parcela host settings; edit with `parcela config`.\n");
        let mut section = "";
        for key in KEYS {
            let value = self.get(key).expect("known key");
            if value.is_null() || value.as_array().is_some_and(Vec::is_empty) {
                continue;
            }
            match key.split_once('.') {
                Some((parent, field)) => {
                    if parent != section {
                        text.push_str(&format!("{parent}:\n"));
                        section = parent;
                    }
                    text.push_str(&format!("  {field}: {value}\n"));
                }
                None => {
                    section = "";
                    text.push_str(&format!("{key}: {value}\n"));
                }
            }
        }
        text
    }

    /// The value of `key`, null when unset.
    pub fn get(&self, key: &str) -> Result<Value> {
        let sharing = &self.sharing;
        Ok(match key {
            "sharing.previews" => json!(sharing.previews),
            "sharing.domains" => json!(sharing.domains),
            "sharing.service" => json!(sharing.service),
            "sharing.domain_port" => json!(sharing.domain_port),
            "sharing.pair_domains" => json!(sharing.pair_domains),
            "sharing.lan_alias" => json!(sharing.lan_alias),
            "sharing.lan_relay" => json!(sharing.lan_relay),
            "sharing.lan" => json!(sharing.lan),
            "sharing.lan_ip" => json!(sharing.lan_ip),
            "sharing.tailscale" => json!(sharing.tailscale),
            "sharing.tailscale_socket" => json!(sharing.tailscale_socket),
            "telemetry" => json!(self.telemetry),
            "updates" => json!(self.updates),
            "worktrees.directory" => json!(self.worktrees.directory),
            "limits.environments" => json!(self.limits.environments),
            "ports.backend" => json!(self.ports.backend),
            "proxy.port" => json!(self.proxy.port),
            "proxy.caddy" => json!(self.proxy.caddy),
            "trust" => json!(self.trust),
            "badge" => json!(self.badge),
            "env.command" => json!(self.env.command),
            "github.repository" => json!(self.github.repository),
            "github.reviewers" => json!(self.github.reviewers),
            "github.preview_authors" => json!(self.github.preview_authors),
            "github.cli" => json!(self.github.cli),
            "github.inbox_file" => json!(self.github.inbox_file),
            "github.checks_file" => json!(self.github.checks_file),
            "github.token_file" => json!(self.github.token_file),
            "github.review_image" => json!(self.github.review_image),
            _ => bail!(unknown(key)),
        })
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<()> {
        let sharing = &mut self.sharing;
        match key {
            "sharing.domains" => {
                let mut domains = Vec::new();
                for domain in value.split(',').filter(|domain| !domain.trim().is_empty()) {
                    let domain = crate::share::domain_name(domain.trim())?;
                    if !domains.contains(&domain) {
                        domains.push(domain);
                    }
                }
                ensure!(!domains.is_empty(), "{key}: name at least one domain");
                sharing.domains = domains;
            }
            "sharing.service" => sharing.service = Some(value.into()),
            "sharing.domain_port" => {
                let port = value
                    .parse::<u16>()
                    .ok()
                    .filter(|port| *port >= 1024)
                    .with_context(|| format!("{key} {value}: use a port between 1024 and 65535"))?;
                sharing.domain_port = Some(port);
            }
            "sharing.lan_alias" => {
                crate::share::lan::validate_alias(value)?;
                sharing.lan_alias = Some(value.into());
            }
            "sharing.lan_relay" => sharing.lan_relay = Some(boolean(key, value)?),
            "sharing.lan" => sharing.lan = Some(boolean(key, value)?),
            "sharing.previews" => sharing.previews = Some(boolean(key, value)?),
            "sharing.pair_domains" => sharing.pair_domains = Some(boolean(key, value)?),
            "sharing.lan_ip" => {
                sharing.lan_ip = Some(
                    value
                        .parse()
                        .with_context(|| format!("{key} {value}: use an IPv4 address"))?,
                );
            }
            "sharing.tailscale" => sharing.tailscale = Some(boolean(key, value)?),
            "sharing.tailscale_socket" => {
                crate::share::validate_socket_path(value)?;
                sharing.tailscale_socket = Some(value.into());
            }
            "telemetry" => self.telemetry = Some(boolean(key, value)?),
            "updates" => self.updates = Some(boolean(key, value)?),
            "worktrees.directory" => {
                directory_path(value)?;
                self.worktrees.directory = Some(value.trim_end_matches('/').to_owned());
            }
            "limits.environments" => {
                self.limits.environments = Some(value.parse().with_context(|| {
                    format!("{key}: use a positive integer or `parcela config unset {key}`")
                })?);
            }
            "ports.backend" => {
                let range = port_range(value)?;
                self.ports.backend = Some(format!("{}-{}", range.start(), range.end()));
            }
            "proxy.port" => {
                self.proxy.port = Some(
                    value
                        .parse()
                        .ok()
                        .filter(|port| *port > 0)
                        .with_context(|| {
                            format!("{key} {value}: use a port between 1 and 65535")
                        })?,
                );
            }
            "proxy.caddy" => {
                program(value)?;
                self.proxy.caddy = Some(value.to_owned());
            }
            "trust" => self.trust = Some(boolean(key, value)?),
            "badge" => self.badge = Some(boolean(key, value)?),
            "github.repository" => {
                self.github.repository = Some(value.to_owned());
                self.github.validate()?;
            }
            "github.reviewers" | "github.preview_authors" => {
                let ids = value
                    .split(',')
                    .map(|id| id.trim().parse())
                    .collect::<Result<_, _>>()
                    .with_context(|| {
                        format!("{key} requires comma-separated numeric GitHub user IDs")
                    })?;
                if key == "github.reviewers" {
                    self.github.reviewers = ids;
                } else {
                    self.github.preview_authors = ids;
                }
            }
            "github.inbox_file" => {
                self.github.inbox_file = Some(value.into());
                self.github.validate()?;
            }
            "github.checks_file" => {
                self.github.checks_file = Some(value.into());
                self.github.validate()?;
            }
            "github.token_file" => {
                self.github.token_file = Some(value.into());
                self.github.validate()?;
            }
            "github.review_image" => {
                self.github.review_image = Some(value.into());
                self.github.validate()?;
            }
            "github.cli" => {
                self.github.cli = Some(value.into());
                self.github.validate()?;
            }
            "env.command" => {
                ensure!(!value.trim().is_empty(), "{key} must not be empty");
                self.env.command = Some(value.to_owned());
            }
            _ => bail!(unknown(key)),
        }
        Ok(())
    }

    /// Add `value` to the list at `key`, once.
    pub fn add(&mut self, key: &str, value: &str) -> Result<()> {
        ensure!(
            key == "sharing.domains",
            "{key} is not a list; use `parcela config set`"
        );
        let domain = crate::share::domain_name(value.trim())?;
        if !self.sharing.domains.contains(&domain) {
            self.sharing.domains.push(domain);
        }
        Ok(())
    }

    /// Remove `value` from the list at `key`. The last domain takes its port with it.
    pub fn remove(&mut self, key: &str, value: &str) -> Result<()> {
        ensure!(
            key == "sharing.domains",
            "{key} is not a list; use `parcela config unset`"
        );
        let domain = crate::share::domain_name(value.trim())?;
        let before = self.sharing.domains.len();
        self.sharing.domains.retain(|existing| existing != &domain);
        ensure!(
            self.sharing.domains.len() < before,
            "{domain} is not in {key}"
        );
        if self.sharing.domains.is_empty() {
            self.sharing.domain_port = None;
        }
        Ok(())
    }

    /// Clear `key`. Clearing the domains also clears their port, which needs them.
    pub fn unset(&mut self, key: &str) -> Result<()> {
        let sharing = &mut self.sharing;
        match key {
            "sharing.domains" => (sharing.domains, sharing.domain_port) = (Vec::new(), None),
            "sharing.service" => {
                ensure!(
                    sharing.domains.is_empty(),
                    "clear sharing.domains before removing the Service binding"
                );
                sharing.service = None;
            }
            "sharing.domain_port" => sharing.domain_port = None,
            "sharing.previews" => sharing.previews = None,
            "sharing.pair_domains" => sharing.pair_domains = None,
            "sharing.lan_alias" => sharing.lan_alias = None,
            "sharing.lan_relay" => sharing.lan_relay = None,
            "sharing.lan" => sharing.lan = None,
            "sharing.lan_ip" => sharing.lan_ip = None,
            "sharing.tailscale" => sharing.tailscale = None,
            "sharing.tailscale_socket" => sharing.tailscale_socket = None,
            "telemetry" => self.telemetry = None,
            "updates" => self.updates = None,
            "worktrees.directory" => self.worktrees.directory = None,
            "limits.environments" => self.limits.environments = None,
            "ports.backend" => self.ports.backend = None,
            "proxy.port" => self.proxy.port = None,
            "proxy.caddy" => self.proxy.caddy = None,
            "trust" => self.trust = None,
            "badge" => self.badge = None,
            "env.command" => self.env.command = None,
            "github.repository" => self.github.repository = None,
            "github.reviewers" => self.github.reviewers.clear(),
            "github.preview_authors" => self.github.preview_authors.clear(),
            "github.cli" => self.github.cli = None,
            "github.inbox_file" => self.github.inbox_file = None,
            "github.checks_file" => self.github.checks_file = None,
            "github.token_file" => self.github.token_file = None,
            "github.review_image" => self.github.review_image = None,
            _ => bail!(unknown(key)),
        }
        Ok(())
    }

    /// Each key with its value, unset keys included.
    pub fn entries(&self) -> Vec<(&'static str, Value)> {
        KEYS.iter()
            .map(|key| (*key, self.get(key).expect("known key")))
            .collect()
    }

    /// A positive request selects the entire transport set. A host's port,
    /// access policy and interface still apply to the selected transports.
    /// Returns whether the host chose the full set, for `parcela sharing`.
    pub fn share(&self, request: &mut Request, manifest: &Manifest, role: Role) -> bool {
        if manifest.services.is_empty() {
            return false;
        }
        let sharing = &self.sharing;
        // A lone domain port selects only the saved domains, when eligible.
        let inherit = !request.any() && (role == Role::Primary || sharing.previews == Some(true));
        let defaults = inherit && request.domain_port.is_none();
        if inherit {
            request.domains.clone_from(&sharing.domains);
        }
        if defaults {
            request.lan = sharing.lan == Some(true);
            request.tailscale = sharing.tailscale == Some(true);
        }
        if !request.domains.is_empty() {
            request.domain_port = request.domain_port.or(sharing.domain_port);
            request.service.clone_from(&sharing.service);
            request.pair_domains = sharing.pair_domains == Some(true);
        }
        if request.tailscale {
            request
                .tailscale_socket
                .clone_from(&sharing.tailscale_socket);
        }
        if request.lan || request.lan_ip.is_some() {
            request.lan_alias.clone_from(&sharing.lan_alias);
            request.lan_relay = sharing.lan_relay.unwrap_or(false);
            request.lan_ip = request.lan_ip.or(sharing.lan_ip);
        }
        defaults
    }

    /// The directory `parcela create` puts new checkouts in, when set.
    pub fn worktrees_directory(&self) -> Result<Option<PathBuf>> {
        self.worktrees
            .directory
            .as_deref()
            .map(directory_path)
            .transpose()
    }

    /// The Caddy binary to run: `proxy.caddy`, else `caddy` on PATH.
    pub fn caddy(&self) -> String {
        self.proxy
            .caddy
            .as_deref()
            .and_then(|caddy| program(caddy).ok())
            .map_or_else(
                || "caddy".into(),
                |path| path.to_string_lossy().into_owned(),
            )
    }

    pub fn backend_ports(&self) -> RangeInclusive<u16> {
        self.ports
            .backend
            .as_deref()
            .and_then(|range| port_range(range).ok())
            .unwrap_or(BACKEND_PORTS)
    }
}

fn boolean(key: &str, value: &str) -> Result<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Ok(true),
        "false" | "no" | "off" | "0" => Ok(false),
        _ => bail!("{key} {value}: use true or false"),
    }
}

/// An absolute path, or one under `~/`.
fn directory_path(value: &str) -> Result<PathBuf> {
    let path = match value.strip_prefix('~') {
        Some("") => home()?,
        Some(rest) if rest.starts_with('/') => home()?.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(value),
    };
    ensure!(
        path.is_absolute(),
        "worktrees.directory {value}: use an absolute path or one under ~/"
    );
    Ok(path)
}

/// A program name looked up on PATH, or an absolute path or one under `~/`.
fn program(value: &str) -> Result<PathBuf> {
    ensure!(!value.trim().is_empty(), "proxy.caddy must not be empty");
    if !value.contains('/') {
        return Ok(PathBuf::from(value));
    }
    let path = match value.strip_prefix("~/") {
        Some(rest) => home()?.join(rest),
        None => PathBuf::from(value),
    };
    ensure!(
        path.is_absolute(),
        "proxy.caddy {value}: use a program name, an absolute path or one under ~/"
    );
    Ok(path)
}

/// The Caddy binary this machine uses, for code without a loaded [`Host`].
pub fn caddy() -> String {
    Host::current().map_or_else(|_| "caddy".into(), |host| host.caddy())
}

fn port_range(value: &str) -> Result<RangeInclusive<u16>> {
    let range = value
        .split_once('-')
        .and_then(|(start, end)| Some((start.trim().parse().ok()?, end.trim().parse().ok()?)))
        .filter(|(start, end): &(u16, u16)| *start >= 1024 && start <= end)
        .with_context(|| {
            format!("ports.backend {value}: use a range like 20000-29999, from port 1024 up")
        })?;
    Ok(range.0..=range.1)
}

fn unknown(key: &str) -> String {
    format!("unknown key {key}; use one of: {}", KEYS.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(services: &str) -> Manifest {
        Manifest::parse(&format!("version: 1\nproject: app\nservices: {services}\n")).unwrap()
    }

    #[test]
    fn round_trips_through_yaml() {
        let mut host = Host::default();
        for (key, value) in [
            ("sharing.domains", "Tower.Example.com.,mb.example.org"),
            ("sharing.previews", "true"),
            ("sharing.domain_port", "1481"),
            ("sharing.pair_domains", "true"),
            ("sharing.lan", "yes"),
            ("sharing.lan_alias", "alice"),
            ("sharing.lan_relay", "yes"),
            ("sharing.lan_ip", "192.168.1.20"),
            ("sharing.tailscale", "false"),
            (
                "sharing.tailscale_socket",
                "/home/alice/private dir/tailscaled.sock",
            ),
            ("telemetry", "off"),
            ("updates", "true"),
            ("worktrees.directory", "/srv/my worktrees: #1/"),
            ("limits.environments", "4"),
            ("ports.backend", " 30000 - 30999"),
            ("proxy.port", "8443"),
            ("proxy.caddy", "/opt/caddy/bin/caddy"),
            ("trust", "false"),
            ("badge", "off"),
            ("env.command", "mise env --json"),
            ("github.repository", "org/demo#123"),
            ("github.reviewers", "12, 34"),
            ("github.preview_authors", "12, 34"),
            ("github.cli", "/opt/bin/gh"),
            ("github.token_file", "/home/alice/private/inbox"),
            ("github.inbox_file", "/home/alice/private/app.json"),
            ("github.checks_file", "/home/alice/private/app.json"),
            ("github.review_image", "/home/alice/private/guest"),
        ] {
            host.set(key, value).unwrap();
        }
        let text = host.to_yaml();
        assert!(
            text.contains("sharing:\n  domains: [\"tower.example.com\",\"mb.example.org\"]\n"),
            "{text}"
        );
        let parsed = Host::parse(&text).unwrap();
        assert_eq!(
            serde_json::to_value(parsed.entries()).unwrap(),
            json!([
                ["sharing.domains", ["tower.example.com", "mb.example.org"]],
                ["sharing.previews", true],
                ["sharing.domain_port", 1481],
                ["sharing.service", null],
                ["sharing.pair_domains", true],
                ["sharing.lan", true],
                ["sharing.lan_alias", "alice"],
                ["sharing.lan_relay", true],
                ["sharing.lan_ip", "192.168.1.20"],
                ["sharing.tailscale", false],
                [
                    "sharing.tailscale_socket",
                    "/home/alice/private dir/tailscaled.sock"
                ],
                ["telemetry", false],
                ["updates", true],
                ["worktrees.directory", "/srv/my worktrees: #1"],
                ["limits.environments", 4],
                ["ports.backend", "30000-30999"],
                ["proxy.port", 8443],
                ["proxy.caddy", "/opt/caddy/bin/caddy"],
                ["trust", false],
                ["badge", false],
                ["env.command", "mise env --json"],
                ["github.repository", "org/demo#123"],
                ["github.reviewers", [12, 34]],
                ["github.preview_authors", [12, 34]],
                ["github.cli", "/opt/bin/gh"],
                ["github.token_file", "/home/alice/private/inbox"],
                ["github.inbox_file", "/home/alice/private/app.json"],
                ["github.checks_file", "/home/alice/private/app.json"],
                ["github.review_image", "/home/alice/private/guest"],
            ])
        );
        assert_eq!(parsed.backend_ports(), 30000..=30999);
        let empty = Host::parse(&Host::default().to_yaml()).unwrap();
        assert!(!empty.to_yaml().contains("domains"));
    }

    #[test]
    fn rejects_bad_keys_and_values() {
        let mut host = Host::default();
        assert!(host.set("sharing.funnel", "true").is_err());
        assert!(host.set("github.inbox_file", "relative").is_err());
        assert!(host.set("github.checks_file", "relative").is_err());
        assert!(host.set("github.review_image", "relative").is_err());
        assert!(host.set("github.preview_authors", "1,0").is_err());
        assert!(
            host.set("sharing.domains", "a.example.com,localhost")
                .is_err()
        );
        assert!(host.add("telemetry", "false").is_err());
        assert!(host.remove("sharing.domains", "a.example.com").is_err());
        assert!(host.set("sharing.domain_port", "80").is_err());
        assert!(host.set("sharing.lan", "maybe").is_err());
        assert!(host.set("sharing.lan_ip", "::1").is_err());
        assert!(host.set("worktrees.directory", "worktrees").is_err());
        assert!(host.set("limits.environments", "0").is_err());
        assert!(Host::parse("limits:\n  environments: 0\n").is_err());
        assert!(host.set("ports.backend", "500-600").is_err());
        assert!(host.set("ports.backend", "30000-20000").is_err());
        assert!(host.set("proxy.port", "0").is_err());
        assert!(host.set("proxy.caddy", "bin/caddy").is_err());
        assert!(host.set("env.command", " ").is_err());
        assert!(Host::parse("sharing:\n  domain_port: 1481\n").is_err());
        assert!(Host::parse("sharing:\n  funnel: true\n").is_err());
        assert!(Host::parse("ports:\n  backend: lots\n").is_err());
    }

    #[test]
    fn worktrees_directory_expands_home() {
        let mut host = Host::default();
        host.set("worktrees.directory", "~/worktrees").unwrap();
        assert_eq!(
            host.worktrees_directory().unwrap().unwrap(),
            home().unwrap().join("worktrees")
        );
    }

    #[test]
    fn publisher_defaults_are_scoped_and_never_widen_an_explicit_request() {
        let mut host = Host::parse(
            "sharing: {domains: [tower.example.com], domain_port: 1481, pair_domains: true, lan: true, lan_ip: 10.0.0.2, tailscale: true}",
        )
        .unwrap();
        let web = manifest("{web: {command: serve, http: {healthcheck: /}}}");
        let mut request = Request::default();
        assert!(!host.share(&mut request, &web, Role::Preview));
        assert!(!request.any());
        assert_eq!(request.domain_port, None);
        assert!(!request.pair_domains);
        assert!(host.share(&mut request, &web, Role::Primary));
        assert_eq!(request.domains, ["tower.example.com"]);
        assert!(request.lan && request.tailscale);
        assert_eq!(request.lan_ip, Some(Ipv4Addr::new(10, 0, 0, 2)));

        host.sharing.previews = Some(true);
        let mut preview = Request::default();
        assert!(host.share(&mut preview, &web, Role::Preview));
        assert!(preview.lan && preview.tailscale && preview.pair_domains);
        assert_eq!(preview.domain_port, Some(1481));

        for role in [Role::Primary, Role::Preview] {
            let mut explicit = Request {
                domains: vec!["other.example.com".into()],
                ..Request::default()
            };
            assert!(!host.share(&mut explicit, &web, role));
            assert_eq!(explicit.domains, ["other.example.com"]);
            assert_eq!(explicit.domain_port, Some(1481));
            assert!(explicit.pair_domains && !explicit.lan && !explicit.tailscale);
            let mut local_network = Request {
                lan: true,
                ..Request::default()
            };
            assert!(!host.share(&mut local_network, &web, role));
            assert_eq!(local_network.lan_ip, request.lan_ip);
            assert!(local_network.domains.is_empty() && !local_network.tailscale);
        }

        let mut request = Request::default();
        host.share(
            &mut request,
            &manifest("{worker: {command: work}}"),
            Role::Primary,
        );
        assert!(!request.any(), "a project without a URL is never shared");

        let address_only = Host::parse("sharing:\n  lan_ip: 10.0.0.2\n").unwrap();
        let mut request = Request::default();
        address_only.share(&mut request, &web, Role::Primary);
        assert!(
            !request.any(),
            "an address alone never turns LAN sharing on"
        );
    }

    #[test]
    fn domains_add_once_and_the_last_removal_clears_the_port() {
        let mut host = Host::default();
        host.add("sharing.domains", "a.example.com").unwrap();
        host.add("sharing.domains", "A.example.com.").unwrap();
        host.add("sharing.domains", "b.example.com").unwrap();
        host.set("sharing.domain_port", "1481").unwrap();
        assert_eq!(host.sharing.domains, ["a.example.com", "b.example.com"]);
        host.remove("sharing.domains", "a.example.com").unwrap();
        assert_eq!(host.sharing.domain_port, Some(1481));
        host.remove("sharing.domains", "b.example.com").unwrap();
        assert!(host.sharing.domains.is_empty() && host.sharing.domain_port.is_none());
        host.set("sharing.domains", "a.example.com").unwrap();
        host.set("sharing.domain_port", "1481").unwrap();
        host.unset("sharing.domains").unwrap();
        assert!(host.sharing.domain_port.is_none());
    }
}
