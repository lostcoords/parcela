//! Turn one reviewed file into a bounded, offline Compose create document.
//! Docker never sees the checkout file, its directory, an .env or an override.
//! Project code gets only exact container IDs through the normal command graph.

use super::{Binding, Client, Engine, Manifest, Workspace, service_name};
use crate::{machine::policy, project::config::Compose};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Component, Path},
};

const LIMIT: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    image: String,
    network_mode: String,
    #[serde(default)]
    command: Option<Vec<String>>,
    #[serde(default)]
    volumes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    services: BTreeMap<String, Service>,
    #[serde(default)]
    volumes: BTreeMap<String, Option<Empty>>,
}

type Mounts = BTreeMap<String, (String, bool)>;

// Save an identity for the invocation and exact mount access. Neither
// argument values nor image entrypoint contents belong in the inventory.
fn fingerprint(image: &str, command: &Value, entrypoint: &Value, mounts: Mounts) -> Result<String> {
    Ok(policy::digest(&serde_json::to_vec(&(
        image, command, entrypoint, mounts,
    ))?))
}

pub(super) fn inspect(container: &Value) -> Result<String> {
    let mut mounts = Mounts::new();
    for mount in container["Mounts"]
        .as_array()
        .context("missing container mounts")?
    {
        let target = mount["Destination"]
            .as_str()
            .context("missing mount destination")?;
        let name = mount["Name"].as_str().context("missing mount name")?;
        let writable = mount["RW"].as_bool().context("missing mount access")?;
        ensure!(
            mount["Type"] == "volume"
                && mounts
                    .insert(target.to_owned(), (name.to_owned(), writable))
                    .is_none(),
            "unexpected Compose mount"
        );
    }
    fingerprint(
        container["Image"]
            .as_str()
            .context("missing container image")?,
        &container["Config"]["Cmd"],
        &container["Config"]["Entrypoint"],
        mounts,
    )
}

pub(in crate::machine) struct Project {
    pub digest: String,
    pub host: Manifest,
    pub(super) context: Engine,
    pub(super) spec: Compose,
    document: Document,
}

fn variable(name: &str) -> String {
    format!(
        "PARCELA_COMPOSE_{}_ID",
        name.to_ascii_uppercase().replace(['-', '.'], "_")
    )
}

impl Engine {
    fn select(value: Option<&str>) -> Result<Self> {
        ensure!(
            cfg!(target_os = "linux"),
            "Compose dependencies require a Linux account"
        );
        if value == Some("unix:///run/docker.sock") {
            return Ok(Self::Machine);
        }
        // SAFETY: geteuid has no preconditions.
        let rootless = format!("unix:///run/user/{}/docker.sock", unsafe {
            libc::geteuid()
        });
        ensure!(
            value == Some(rootless.as_str()),
            "compose_context: explicitly set DOCKER_HOST in the private inputs to {rootless} or unix:///run/docker.sock for a trusted engine"
        );
        Ok(Self::Rootless)
    }
}

impl Project {
    /// Remove the released CLI's generated shell node. Native dependencies
    /// start before every hook, and stop only after the host graph finishes.
    pub fn read(
        workspace: &Workspace,
        manifest: &Manifest,
        inputs: &BTreeMap<String, Option<String>>,
    ) -> Result<Option<Self>> {
        let Some((name, process)) = manifest.processes.iter().find(|(_, p)| p.compose.is_some())
        else {
            return Ok(None);
        };
        ensure!(
            process.depends_on.is_empty() && process.env.is_empty() && manifest.processes.len() > 1,
            "Compose needs a host command and must be an independent dependency without service env"
        );
        let name = name.clone();
        let spec = process
            .compose
            .clone()
            .context("missing Compose declaration")?;
        ensure!(
            spec.routes.is_empty() && spec.ports.is_empty(),
            "compose_ports: published ports and HTTP forwarding are unavailable"
        );
        ensure!(
            !manifest
                .environment
                .keys()
                .chain(manifest.processes.values().flat_map(|p| p.env.keys()))
                .any(|k| k.starts_with("DOCKER_")
                    || k.starts_with("COMPOSE_")
                    || k.starts_with("PARCELA_COMPOSE_"))
                && !inputs
                    .keys()
                    .any(|k| k.starts_with("COMPOSE_")
                        || k.starts_with("DOCKER_") && k != "DOCKER_HOST"),
            "set only DOCKER_HOST in private inputs, leave Compose identity to Parcela"
        );
        let context = Engine::select(inputs.get("DOCKER_HOST").and_then(Option::as_deref))?;
        ensure!(
            Path::new(&spec.file).file_name().and_then(|v| v.to_str()) == Some(&spec.file),
            "place the Compose file at the checkout root"
        );
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(workspace.verified()?.source.join(&spec.file))
            .context("open Compose file")?;
        ensure!(
            file.metadata()?.is_file(),
            "expected a regular Compose file"
        );
        let mut text = String::new();
        file.take(LIMIT as u64 + 1).read_to_string(&mut text)?;
        let mut manifest = manifest.clone();
        manifest.processes.remove(&name);
        for service in manifest.processes.values_mut() {
            service.depends_on.retain(|d| d != &name);
        }
        for hook in [&mut manifest.hooks.setup, &mut manifest.hooks.prestart]
            .into_iter()
            .flatten()
        {
            hook.depends_on.retain(|d| d != &name);
        }
        manifest.validate()?;
        Self::parse(spec, context, &text, manifest).map(Some)
    }

    fn parse(mut spec: Compose, context: Engine, text: &str, host: Manifest) -> Result<Self> {
        ensure!(text.len() <= LIMIT, "Compose file exceeds 64 KiB");
        let options = serde_saphyr::options! {
            alias_limits: serde_saphyr::alias_limits! { max_total_replayed_events: 0 },
            merge_keys: serde_saphyr::MergeKeyPolicy::Error,
        };
        let document: Document = serde_saphyr::from_str_with_options(text, options)
            .map_err(|_| anyhow::anyhow!("compose_config: use only image, command arrays, network_mode none and private named volumes, with no ports"))?;
        let mut keys = BTreeSet::new();
        let mut used = BTreeSet::new();
        ensure!(
            (1..=8).contains(&spec.services.len())
                && document.services.len() == spec.services.len()
                && spec
                    .services
                    .iter()
                    .all(|key| document.services.contains_key(key)
                        && service_name(key)
                        && key.len() <= 64
                        && keys.insert(variable(key))),
            "declare each Compose service exactly once with a unique variable name"
        );
        for item in document.services.values() {
            ensure!(
                item.network_mode == "none"
                    && !item.image.is_empty()
                    && !item.image.starts_with('-')
                    && item.image.len() <= 256
                    && item
                        .image
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-:/@".contains(&b))
                    && item.command.as_ref().is_none_or(
                        |args| !args.is_empty() && !args.iter().any(|s| s.contains('\0'))
                    ),
                "use a preloaded image and network_mode none"
            );
            let mut targets = BTreeSet::new();
            for mount in &item.volumes {
                let mut fields = mount.split(':');
                let volume = fields.next().unwrap_or_default();
                let target = fields.next().unwrap_or_default();
                ensure!(
                    service_name(volume)
                        && volume.len() <= 64
                        && document.volumes.contains_key(volume)
                        && target.starts_with('/')
                        && target.len() > 1
                        && !target.ends_with('/')
                        && !target.contains("//")
                        && !target.contains("/./")
                        && !target.contains(['$', '\0'])
                        && Path::new(target)
                            .components()
                            .all(|p| matches!(p, Component::RootDir | Component::Normal(_)))
                        && matches!(fields.next(), None | Some("ro" | "rw"))
                        && fields.next().is_none()
                        && targets.insert(Path::new(target)),
                    "Compose mounts must use a declared named volume and a unique absolute target"
                );
                used.insert(volume);
            }
        }
        ensure!(
            used.len() == document.volumes.len() && used.len() <= 16,
            "declare only the named volumes used by these dependencies"
        );
        spec.started = spec.services.clone();
        spec.volumes = document.volumes.keys().cloned().collect();
        Ok(Self {
            digest: policy::digest(text.as_bytes()),
            context,
            spec,
            document,
            host,
        })
    }

    pub(super) fn render(
        &self,
        client: &Client,
        assignment: &Binding,
    ) -> Result<(Value, BTreeMap<String, String>)> {
        let mut config = assignment.overlay();
        let mut configs = BTreeMap::new();
        for (key, item) in &self.document.services {
            let image = client.query(&[
                "image",
                "inspect",
                "--format",
                "{{json .}}",
                "--",
                &item.image,
            ])?;
            let metadata: Value = serde_json::from_str(&image)?;
            let id = metadata["Id"].as_str().context("missing image identity")?;
            ensure!(
                id.strip_prefix("sha256:")
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
                "expected a preloaded image ID"
            );
            let mounts = &metadata["Config"]["Volumes"];
            ensure!(
                mounts.is_null()
                    || mounts.as_object().is_some_and(|paths| paths
                        .keys()
                        .all(|p| item.volumes.iter().any(|v| v.split(':').nth(1) == Some(p)))),
                "declare a named volume for every image volume"
            );
            let mut expected = Mounts::new();
            for volume in &item.volumes {
                let mut fields = volume.split(':');
                let name = fields.next().context("missing volume")?;
                let target = fields.next().context("missing target")?;
                expected.insert(
                    target.to_owned(),
                    (
                        format!("{}_{name}", assignment.project),
                        fields.next() != Some("ro"),
                    ),
                );
            }
            let command = item
                .command
                .as_ref()
                .map_or_else(|| metadata["Config"]["Cmd"].clone(), |args| json!(args));
            configs.insert(
                key.clone(),
                fingerprint(id, &command, &metadata["Config"]["Entrypoint"], expected)?,
            );
            let service = &mut config["services"][key];
            service["image"] = json!(id);
            service["network_mode"] = json!("none");
            service["volumes"] = json!(item.volumes);
            if let Some(command) = &item.command {
                // Pass literal dollars through Compose interpolation.
                service["command"] = json!(
                    command
                        .iter()
                        .map(|s| s.replace('$', "$$"))
                        .collect::<Vec<_>>()
                );
            }
        }
        Ok((config, configs))
    }
}

pub(super) fn export(
    ids: &BTreeMap<String, String>,
    inputs: &mut BTreeMap<String, Option<String>>,
) {
    for (service, id) in ids {
        inputs.insert(variable(service), Some(id.clone()));
    }
}
