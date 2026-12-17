//! A read-only plan from the current manifest, independent of any live run.
//! Project commands, environment values and probe targets never enter this report.
use crate::{
    project::{config::Manifest, startup::Request},
    proxy::frontdoor::FrontDoor,
    state::{
        host::Host,
        registry::{Registry, Role},
    },
};
use anyhow::{Result, anyhow};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize)]
pub struct ResolvedContext<'a> {
    pub workspace: PlannedWorkspace<'a>,
    pub runtime_dir: Option<PathBuf>,
    pub state: &'static str,
    pub planned_urls: BTreeMap<String, String>,
    /// Named ports of the latest run, if any. Reuse depends on availability.
    pub ports: BTreeMap<String, u16>,
    pub named_ports: &'a [String],
    pub active_environments: i64,
    pub environment_limit: Option<std::num::NonZeroU32>,
    pub minimum_backend_ports: usize,
    pub backend_range_size: usize,
    pub services: BTreeMap<&'a str, ServicePlan<'a>>,
    pub hooks: BTreeMap<&'static str, &'a [String]>,
    pub tasks: Vec<&'a str>,
    pub readiness_timeout_seconds: u64,
    pub env_command: bool,
}

#[derive(Debug, Serialize)]
pub struct PlannedWorkspace<'a> {
    pub id: Option<String>,
    pub project_id: &'a str,
    pub source: &'a Path,
    pub role: Role,
    pub label: String,
    pub hostname: String,
}

#[derive(Debug, Serialize)]
pub struct ServicePlan<'a> {
    pub depends_on: &'a [String],
    pub readiness: &'static str,
    pub compose: bool,
    pub stop: bool,
}

impl<'a> ResolvedContext<'a> {
    pub fn inspect(
        state: &Path,
        source: &'a Path,
        manifest: &'a Manifest,
        request: &Request,
    ) -> Result<Self> {
        let registry = Registry::open(state, false)?;
        let (identity, registered) =
            request.resolve_with_workspace(registry.as_ref(), manifest, source)?;
        if let Some(registry) = &registry
            && registered.is_none()
        {
            registry.check_move(source)?;
        }
        let hostname = manifest.hostname(identity.role == Role::Primary, &identity.label)?;
        let (runtime_dir, ports) =
            if let (Some(registry), Some(workspace)) = (&registry, &registered) {
                let ports = registry
                    .session(&workspace.id)?
                    .map(|s| s.ports)
                    .unwrap_or_default();
                (Some(registry.runtime_path(workspace)), ports)
            } else {
                (None, BTreeMap::new())
            };
        let host = Host::current()
            .map_err(|_| anyhow!("cannot read valid host settings. Check `parcela config`"))?;
        let mut planned_urls = BTreeMap::new();
        if !manifest.services.is_empty() {
            let door = FrontDoor::load(state)
                .map_err(|_| anyhow!("cannot read the HTTPS port. Check `parcela doctor`"))?;
            for (name, host) in manifest.service_hosts(&hostname)? {
                planned_urls.insert(name, door.url(&host));
            }
        }
        let mut hooks = manifest
            .hooks
            .iter()
            .map(|(name, hook)| (name, hook.depends_on.as_slice()))
            .collect::<BTreeMap<_, _>>();
        if manifest.hooks.teardown.is_some() {
            hooks.insert("teardown", &[]);
        }
        let services = manifest
            .processes
            .iter()
            .map(|(name, process)| {
                let readiness = if manifest.services.contains_key(name) {
                    "http"
                } else if process.healthcheck.is_some() {
                    "command"
                } else {
                    "process"
                };
                (
                    name.as_str(),
                    ServicePlan {
                        depends_on: &process.depends_on,
                        readiness,
                        compose: process.compose.is_some(),
                        stop: process.stop.is_some(),
                    },
                )
            })
            .collect();
        Ok(Self {
            state: if registered.is_some() {
                "registered"
            } else {
                "unregistered"
            },
            workspace: PlannedWorkspace {
                id: registered.map(|w| w.id),
                source,
                project_id: &manifest.project.id,
                role: identity.role,
                label: identity.label,
                hostname,
            },
            runtime_dir,
            planned_urls,
            ports,
            named_ports: &manifest.ports,
            active_environments: registry
                .as_ref()
                .map(|registry| registry.active_environments(&host))
                .transpose()?
                .unwrap_or_default(),
            environment_limit: host.limits.environments,
            minimum_backend_ports: manifest.services.len() + manifest.ports.len(),
            backend_range_size: host.backend_ports().len(),
            services,
            hooks,
            tasks: manifest.tasks.keys().map(String::as_str).collect(),
            readiness_timeout_seconds: manifest.readiness_timeout_seconds,
            env_command: host.env.command.is_some(),
        })
    }
}
