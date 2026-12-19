//! Trusted account only. Compose may create stopped offline dependencies.
//! Start and stop use the recorded IDs after checking the daemon, immutable
//! ownership, mounts and network scope. A volume is always retained.

mod recipe;
mod runtime;
use super::{Account, Inventory, Manifest, Resource, Workspace};
use crate::{process, project::compose::service_name, state::private::Identity};
use anyhow::{Context, Result, ensure};
pub(in crate::machine) use recipe::Project;
pub(in crate::machine) use runtime::{Session, stop};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    Machine,
    Rootless,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub context: Engine,
    pub daemon: String,
    pub project: String,
    enrollment: Uuid,
    resource: Uuid,
    claim: Uuid,
    services: BTreeSet<String>,
    networks: BTreeSet<String>,
    volumes: BTreeSet<String>,
    observed: Option<Cleanup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    program: Option<runtime::Program>,
    #[serde(default)]
    pub(super) cleanup_started: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Cleanup {
    pub containers: BTreeMap<String, String>,
    pub networks: BTreeMap<String, String>,
    pub retained_volumes: BTreeMap<String, String>,
}

/// Require an explicit local endpoint. No inherited context, registry,
/// project plugin path, Docker config, shell profile or environment file.
struct Client {
    context: Engine,
    path: PathBuf,
    socket: Identity,
    deadline: Instant,
}

impl Client {
    fn open(engine: Engine) -> Result<Self> {
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        ensure!(
            uid != 0,
            "Compose inspection requires an unprivileged account"
        );
        let (path, owner) = match engine {
            Engine::Machine => (PathBuf::from("/run/docker.sock"), 0),
            Engine::Rootless => (PathBuf::from(format!("/run/user/{uid}/docker.sock")), uid),
        };
        let parent = path.parent().context("missing Docker runtime")?;
        let dir = fs::symlink_metadata(parent)?;
        let m = fs::symlink_metadata(&path)?;
        ensure!(
            path.canonicalize()? == path
                && dir.is_dir()
                && dir.uid() == owner
                && dir.mode() & 0o022 == 0
                && (engine != Engine::Rootless || dir.mode() & 0o077 == 0)
                && m.file_type().is_socket()
                && m.uid() == owner
                && m.mode() & 0o002 == 0,
            "unverified Docker socket"
        );
        Ok(Self {
            context: engine,
            socket: Identity::read(&path)?,
            deadline: Instant::now() + Duration::from_secs(25),
            path,
        })
    }

    fn query(&self, args: &[&str]) -> Result<String> {
        self.execute(args, Stdio::null(), 5)
    }

    fn execute(&self, args: &[&str], input: Stdio, seconds: u64) -> Result<String> {
        ensure!(self.socket.matches(&self.path), "Docker socket changed");
        let mut cmd = Command::new("/usr/bin/docker");
        cmd.current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin")
            .env("HOME", "/nonexistent")
            .env("COMPOSE_DISABLE_ENV_FILE", "1")
            .args(["--config", "/nonexistent", "--host"])
            .arg(format!("unix://{}", self.path.display()))
            .args(args);
        let timeout = self.deadline.saturating_duration_since(Instant::now());
        ensure!(!timeout.is_zero(), "Docker inspection timed out");
        let output = process::capture_with_input(
            &mut cmd,
            timeout.min(Duration::from_secs(seconds)),
            4_000_000,
            input,
        )?;
        ensure!(
            self.socket.matches(&self.path) && output.status.success(),
            "Docker command failed or socket changed"
        );
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    fn daemon(&self) -> Result<String> {
        let details = self.query(&[
            "info",
            "--format",
            "[{{json .ID}},{{json .SecurityOptions}}]",
        ])?;
        let (id, security): (String, Vec<String>) = serde_json::from_str(&details)?;
        ensure!(
            security.iter().any(|s| s == "name=rootless") == (self.context == Engine::Rootless),
            "Docker privilege mode does not match the selected local socket"
        );
        ensure!(
            (16..=128).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-:".contains(&b)),
            "missing Docker identity"
        );
        Ok(id)
    }

    /// A rootless daemon may answer info and create stopped containers
    /// before its user's systemd manager can accept a delegated scope.
    /// This is a launch check only. Keep inspection and stop independent.
    fn before_launch(&self) -> Result<()> {
        if self.context == Engine::Rootless
            && self.query(&["info", "--format", "{{.CgroupDriver}}"])? == "systemd"
        {
            // SAFETY: geteuid has no preconditions.
            let uid = unsafe { libc::geteuid() };
            let scope = format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/cgroup.controllers");
            ensure!(
                std::path::Path::new(&scope).is_file()
                    && self
                        .path
                        .with_file_name("bus")
                        .symlink_metadata()
                        .is_ok_and(|m| m.uid() == uid && m.file_type().is_socket()),
                "compose_context: rootless Docker requires this account's systemd user manager, D-Bus and cgroup delegation"
            );
        }
        Ok(())
    }

    /// A bulk CLI exit cannot distinguish a daemon rejection from an
    /// interrupted request. Use one Engine reply per pinned ID. Transport
    /// errors and timeouts leave the durable start obligation untouched.
    fn start(&self, id: &str, before_send: impl FnOnce() -> Result<()>) -> Result<bool> {
        use http_body_util::Empty;
        use hyper::{Request, StatusCode, body::Bytes, client::conn::http1};
        use hyper_util::rt::TokioIo;
        use tokio::{net::UnixStream, time::timeout};

        ensure!(
            id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid Docker ID"
        );
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        ensure!(!remaining.is_zero(), "Docker start timed out");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let result = runtime.block_on(async {
            timeout(remaining.min(Duration::from_secs(15)), async {
                let socket = UnixStream::connect(&self.path).await?;
                ensure!(
                    self.socket.matches(&self.path)
                        && socket.peer_cred()?.uid() == fs::symlink_metadata(&self.path)?.uid(),
                    "Docker socket changed"
                );
                let (mut sender, connection) = http1::handshake(TokioIo::new(socket)).await?;
                tokio::spawn(connection);
                let request = Request::post(format!("/v1.44/containers/{id}/start"))
                    .header("host", "docker")
                    .body(Empty::<Bytes>::new())?;
                before_send()?;
                let response = sender.send_request(request).await?;
                match response.status() {
                    StatusCode::NO_CONTENT => Ok(true),
                    StatusCode::NOT_MODIFIED
                    | StatusCode::BAD_REQUEST
                    | StatusCode::NOT_FOUND
                    | StatusCode::INTERNAL_SERVER_ERROR => Ok(false),
                    _ => anyhow::bail!("unexpected Docker start response"),
                }
            })
            .await
            .context("Docker start timed out")?
        })?;
        ensure!(self.socket.matches(&self.path), "Docker socket changed");
        Ok(result)
    }

    fn objects(&self, kind: &str, project: &str) -> Result<Vec<String>> {
        let mut args = vec![kind, "ls", "--quiet"];
        if kind == "container" {
            args.push("--all");
        }
        if kind != "volume" {
            args.push("--no-trunc");
        }
        let label = format!("label=com.docker.compose.project={project}");
        let labelled = self.query(&[&args[..], &["--filter", &label]].concat())?;
        let names: Vec<_> = labelled.lines().map(str::to_owned).collect();
        ensure!(names.len() <= 64, "too many Compose {kind} resources");
        // A matching object without labels is an ownership conflict too.
        let prefix = format!("name={project}");
        let occupied = self.query(&[&args[..], &["--filter", &prefix]].concat())?;
        ensure!(
            occupied.lines().all(|n| names.iter().any(|id| id == n)),
            "unowned Docker {kind} uses the requested project"
        );
        Ok(names)
    }

    fn inspect(&self, kind: &str, id: &str) -> Result<Value> {
        ensure!(
            service_name(id) && !id.starts_with('-'),
            "invalid Docker identifier"
        );
        let body = self.query(&[kind, "inspect", "--format", "{{json .}}", "--", id])?;
        Ok(serde_json::from_str(&body)?)
    }
}

impl Binding {
    /// Only show the saved inventory. Never send the recipe or ownership
    /// claim to a browser, or contact a Docker engine for a registration change.
    pub(super) fn recorded(&self, resource: &Resource) -> Result<Value> {
        ensure!(
            self.enrollment == resource.enrollment
                && self.resource == resource.id
                && self.project == resource.compose_project(),
            "Compose record belongs to another resource"
        );
        Ok(json!({
            "project": self.project, "context": self.context, "daemon": self.daemon,
            "services": self.services, "networks": self.networks, "volumes": self.volumes,
            "observed": self.observed, "cleanup_started": self.cleanup_started,
        }))
    }

    fn reserve(resource: &Resource, manifest: &Manifest, context: Engine) -> Result<Self> {
        let compose = manifest.compose().context("no Compose service declared")?;
        Self::reserve_spec(resource, compose, context)
    }

    fn reserve_spec(
        resource: &Resource,
        compose: &crate::project::config::Compose,
        context: Engine,
    ) -> Result<Self> {
        ensure!(
            !compose.started.is_empty() && compose.ports.is_empty() && compose.routes.is_empty(),
            "only resolved Compose projects without published ports can be inspected"
        );
        let names = |items: &Vec<String>| -> Result<BTreeSet<String>> {
            let set: BTreeSet<_> = items.iter().cloned().collect();
            ensure!(
                set.len() <= 64 && set.len() == items.len() && set.iter().all(|n| service_name(n)),
                "invalid Compose resource names"
            );
            Ok(set)
        };
        let client = Client::open(context)?;
        let daemon = client.daemon()?;
        let project = resource.compose_project();
        for kind in ["container", "network", "volume"] {
            ensure!(
                client.objects(kind, &project)?.is_empty(),
                "retained Compose {kind} requires inspection before setup"
            );
        }
        ensure!(client.daemon()? == daemon, "Docker engine changed");
        Ok(Self {
            context,
            daemon,
            project,
            resource: resource.id,
            enrollment: resource.enrollment,
            claim: Uuid::new_v4(),
            services: names(&compose.started)?,
            volumes: names(&compose.volumes)?,
            networks: names(&compose.networks)?,
            observed: None,
            program: None,
            cleanup_started: false,
        })
    }

    fn labels(&self) -> BTreeMap<&'static str, String> {
        BTreeMap::from([
            ("run.parcela.enrollment", self.enrollment.to_string()),
            ("run.parcela.resource", self.resource.to_string()),
            ("run.parcela.claim", self.claim.to_string()),
        ])
    }

    /// Generated only for the pinned checkout. Project-defined resource
    /// names cannot override the verified project and volume names.
    pub fn overlay(&self) -> Value {
        let map = |names: &BTreeSet<String>| {
            names
                .iter()
                .map(|name| (name.clone(), json!({"labels":self.labels()})))
                .collect::<BTreeMap<_, _>>()
        };
        json!({"services":map(&self.services),"volumes":map(&self.volumes),"networks":map(&self.networks)})
    }

    fn key(&self, labels: &Value, kind: &str) -> Result<String> {
        ensure!(
            labels["com.docker.compose.project"] == self.project
                && self.labels().iter().all(|(k, v)| labels[*k] == *v),
            "foreign Compose {kind} labels"
        );
        let key = labels[format!("com.docker.compose.{kind}")]
            .as_str()
            .context("missing Compose label")?;
        ensure!(service_name(key), "invalid Compose object key");
        Ok(key.to_owned())
    }

    fn private_network(&self, container: &Value, networks: &BTreeMap<String, String>) -> bool {
        let host = &container["HostConfig"];
        if host["PublishAllPorts"] != false
            || !(host["PortBindings"].is_null()
                || host["PortBindings"]
                    .as_object()
                    .is_some_and(|p| p.is_empty()))
        {
            return false;
        }
        let Some(mode) = host["NetworkMode"].as_str() else {
            return false;
        };
        let endpoints = &container["NetworkSettings"]["Networks"];
        if mode == "none" {
            return endpoints.is_null()
                || endpoints
                    .as_object()
                    .is_some_and(|links| links.keys().all(|k| k == "none"));
        }
        // Never infer ownership of host, default, shared container or other
        // networks from a service label. Require every bridge's exact ID.
        let prefix = format!("{}_", self.project);
        endpoints.as_object().is_some_and(|links| {
            links.contains_key(mode)
                && links.iter().all(|(name, endpoint)| {
                    name.strip_prefix(&prefix)
                        .and_then(|key| networks.get(key))
                        .is_some_and(|id| !id.is_empty() && endpoint["NetworkID"] == *id)
                })
        })
    }

    fn inspect(&self, record: &Resource) -> Result<Cleanup> {
        self.observe(record, true).map(|(scope, _)| scope)
    }

    fn observe(
        &self,
        record: &Resource,
        stopped: bool,
    ) -> Result<(Cleanup, BTreeMap<String, runtime::State>)> {
        ensure!(
            self.resource == record.id
                && self.enrollment == record.enrollment
                && self.project == record.compose_project(),
            "Compose owner changed"
        );
        let client = Client::open(self.context)?;
        ensure!(client.daemon()? == self.daemon, "Docker engine changed");
        let mut result = Cleanup::default();
        for id in client.objects("volume", &self.project)? {
            let volume = client.inspect("volume", &id)?;
            let key = self.key(&volume["Labels"], "volume")?;
            ensure!(
                self.volumes.contains(&key)
                    && format!("{}_{key}", self.project) == id
                    && volume["Name"] == id
                    && volume["Scope"] == "local"
                    && volume["Driver"] == "local"
                    && volume["Options"].is_null(),
                "unverified Compose volume"
            );
            let created = volume["CreatedAt"]
                .as_str()
                .filter(|v| !v.is_empty())
                .context("missing volume creation time")?;
            result.retained_volumes.insert(id, created.to_owned());
        }
        ensure!(
            self.volumes.len() == result.retained_volumes.len(),
            "missing Compose volume"
        );
        for id in client.objects("network", &self.project)? {
            let network = client.inspect("network", &id)?;
            let key = self.key(&network["Labels"], "network")?;
            ensure!(
                self.networks.contains(&key)
                    && network["Name"] == format!("{}_{key}", self.project)
                    && network["Id"] == id
                    && network["Driver"] == "bridge"
                    && network["Scope"] == "local"
                    && (network["Containers"].is_null()
                        || network["Containers"]
                            .as_object()
                            .is_some_and(|c| c.is_empty()))
                    && result.networks.insert(key, id).is_none(),
                "unverified Compose network"
            );
        }
        let mut states = BTreeMap::new();
        for id in client.objects("container", &self.project)? {
            let container = client.inspect("container", &id)?;
            let key = self.key(&container["Config"]["Labels"], "service")?;
            ensure!(
                self.services.contains(&key)
                    && container["Id"] == id
                    && id.len() == 64
                    && id.bytes().all(|b| b.is_ascii_hexdigit())
                    && (!stopped
                        || matches!(
                            container["State"]["Status"].as_str(),
                            Some("created" | "exited")
                        ))
                    && self.private_network(&container, &result.networks),
                "Compose container must be stopped and private"
            );
            if let Some(program) = &self.program {
                states.insert(key.clone(), program.state(&key, &container)?);
            }
            for mount in container["Mounts"]
                .as_array()
                .context("missing container mounts")?
            {
                ensure!(
                    mount["Type"] == "volume"
                        && mount["Name"]
                            .as_str()
                            .is_some_and(|name| result.retained_volumes.contains_key(name)),
                    "unverified Compose mount"
                );
            }
            ensure!(
                result.containers.insert(key, id).is_none(),
                "duplicate Compose service"
            );
        }
        ensure!(client.daemon()? == self.daemon, "Docker engine changed");
        Ok((result, states))
    }

    fn verify(&self, scope: &Cleanup) -> Result<()> {
        if let Some(expected) = &self.observed {
            // Containers and networks can disappear only after an explicit
            // cleanup decision for this exact list of IDs.
            // A replaced ID, new object or missing volume is never implicit.
            ensure!(
                (scope == expected || self.cleanup_started)
                    && scope.retained_volumes == expected.retained_volumes
                    && scope
                        .containers
                        .iter()
                        .all(|(name, id)| expected.containers.get(name) == Some(id))
                    && scope
                        .networks
                        .iter()
                        .all(|(name, id)| expected.networks.get(name) == Some(id)),
                "Compose resource identity changed"
            );
        } else {
            ensure!(
                !self.cleanup_started
                    && scope.containers.len() == self.services.len()
                    && scope.networks.len() == self.networks.len(),
                "incomplete Compose project"
            );
        }
        Ok(())
    }
}

enum Inspection<'a> {
    Record,
    Preview,
    BeginCleanup(&'a Cleanup),
}

impl Inventory {
    fn bind(&self, ws: &Workspace, manifest: &Manifest, context: Engine) -> Result<Binding> {
        let record = self
            .inspect(ws, manifest)?
            .resource
            .context("no recorded data")?;
        ensure!(
            record.compose.is_none(),
            "Compose resources are already pinned"
        );
        let binding = Binding::reserve(&record, manifest, context)?;
        let _lock = self.lock()?;
        let mut current = self
            .inspect(ws, manifest)?
            .resource
            .context("data ownership changed")?;
        ensure!(
            current.generation == record.generation && current.compose.is_none(),
            "concurrent Compose assignment"
        );
        current.compose = Some(binding.clone());
        self.save(&current)?;
        Ok(binding)
    }

    fn inspect_stopped(
        &self,
        ws: &Workspace,
        manifest: &Manifest,
        action: Inspection<'_>,
    ) -> Result<Cleanup> {
        let record = self
            .inspect(ws, manifest)?
            .resource
            .context("no recorded data")?;
        let binding = record
            .compose
            .as_ref()
            .context("no pinned Compose project")?;
        ensure!(
            matches!(action, Inspection::Record) == binding.observed.is_none(),
            "incomplete or already recorded Compose assignment"
        );
        ensure!(
            !binding
                .program
                .as_ref()
                .is_some_and(runtime::Program::active),
            "stop Compose dependencies before inspecting cleanup"
        );
        let scope = binding.inspect(&record)?;
        binding.verify(&scope)?;
        let _lock = self.lock()?;
        let mut current = self
            .inspect(ws, manifest)?
            .resource
            .context("data ownership changed")?;
        ensure!(
            current.generation == record.generation && current.compose == record.compose,
            "Compose assignment changed"
        );
        let binding = current.compose.as_mut().context("missing assignment")?;
        match action {
            Inspection::Record => binding.observed = Some(scope.clone()),
            Inspection::Preview => return Ok(scope),
            Inspection::BeginCleanup(expected) => {
                ensure!(
                    !binding.cleanup_started && expected == &scope,
                    "Compose cleanup changed, review the remaining resources"
                );
                binding.cleanup_started = true;
            }
        }
        self.save(&current)?;
        Ok(scope)
    }
}

/// Reserve the engine and a unique ownership label before Compose creates
/// anything. These operations are available to the trusted account only.
pub fn pin(
    account: &Account,
    ws: &Workspace,
    manifest: &Manifest,
    context: Engine,
) -> Result<Binding> {
    Inventory::open(account)?.bind(ws, manifest, context)
}

/// Save the exact stopped container and network IDs after creation.
pub fn record(account: &Account, ws: &Workspace, manifest: &Manifest) -> Result<Cleanup> {
    Inventory::open(account)?.inspect_stopped(ws, manifest, Inspection::Record)
}

/// Revalidate the pinned engine, labels, mounts and IDs immediately before
/// showing the remaining resources to the owner. Never remove a volume.
pub fn preview(account: &Account, ws: &Workspace, manifest: &Manifest) -> Result<Cleanup> {
    Inventory::open(account)?.inspect_stopped(ws, manifest, Inspection::Preview)
}

/// Persist the owner's approval for exactly these IDs before cleanup. This
/// neither mutates the engine nor permits deletion of any volume. A later
/// preview rejects replacements while tolerating interrupted removal.
pub fn begin_cleanup(
    account: &Account,
    ws: &Workspace,
    manifest: &Manifest,
    expected: &Cleanup,
) -> Result<()> {
    Inventory::open(account)?.inspect_stopped(ws, manifest, Inspection::BeginCleanup(expected))?;
    Ok(())
}

#[cfg(test)]
mod tests;
