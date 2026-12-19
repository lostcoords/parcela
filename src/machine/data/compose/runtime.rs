//! Pin IDs while every container is still stopped. Persist the launch
//! obligation before contacting the daemon. Recovery never repeats a start.

use super::{Account, Binding, Client, Inventory, Manifest, Project, Resource, Workspace, recipe};
use crate::{ingress::elapsed, machine::ipc, process};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::Seek,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Program {
    digest: String,
    configs: BTreeMap<String, String>,
    active: Option<Activation>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Activation {
    run: Uuid,
    boot: String,
    generation: i64,
    // If the supervisor dies waiting for the daemon, a stopped container
    // might still be about to start. Retain the obligation until each
    // command is known to have completed, including a fast exit.
    pending: BTreeMap<String, String>,
}

pub(super) struct State {
    running: bool,
    ready: bool,
    started: String,
}

impl Program {
    pub(super) fn active(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn state(&self, key: &str, data: &Value) -> Result<State> {
        let host = &data["HostConfig"];
        let state = &data["State"];
        ensure!(
            self.configs.get(key) == Some(&recipe::inspect(data)?)
                && host["NetworkMode"] == "none"
                && host["Privileged"] == false
                && host["AutoRemove"] == false
                && matches!(host["RestartPolicy"]["Name"].as_str(), Some("" | "no"))
                && matches!(
                    state["Status"].as_str(),
                    Some("created" | "exited" | "running")
                ),
            "compose_changed: inspect the pinned image, network and container state"
        );
        let running = state["Status"] == "running";
        let health = &state["Health"];
        Ok(State {
            running,
            ready: running && (health.is_null() || health["Status"] == "healthy"),
            started: state["StartedAt"]
                .as_str()
                .context("missing start evidence")?
                .to_owned(),
        })
    }
}

impl Binding {
    fn client(&self) -> Result<Client> {
        self.client_until(Instant::now() + Duration::from_secs(25))
    }

    fn client_until(&self, deadline: Instant) -> Result<Client> {
        let mut client = Client::open(self.context)?;
        client.deadline = client.deadline.min(deadline);
        ensure!(client.daemon()? == self.daemon, "Docker engine changed");
        Ok(client)
    }

    fn program(&self) -> Result<&Program> {
        self.program.as_ref().context("unverified Compose recipe")
    }

    fn program_mut(&mut self) -> Result<&mut Program> {
        self.program.as_mut().context("unverified Compose recipe")
    }

    fn probe(&self, require_running: bool, deadline: Instant) -> Result<bool> {
        let client = self.client_until(deadline)?;
        let ids = self.ids()?;
        let mut args = vec!["container", "inspect", "--"];
        args.extend(ids.values().map(String::as_str));
        let containers: Vec<Value> = serde_json::from_str(&client.query(&args)?)?;
        ensure!(containers.len() == ids.len(), "missing Compose container");
        let mut ready = true;
        for ((key, id), data) in ids.iter().zip(containers) {
            ensure!(
                data["Id"] == *id
                    && self.key(&data["Config"]["Labels"], "service")? == *key
                    && self.private_network(&data, &BTreeMap::new()),
                "Compose identity or isolation changed"
            );
            let state = self.program()?.state(key, &data)?;
            ensure!(
                !require_running || state.running,
                "Compose dependency {key} stopped"
            );
            ready &= state.ready;
        }
        Ok(ready)
    }

    fn clear_pending(&mut self) -> Result<()> {
        self.program_mut()?
            .active
            .as_mut()
            .context("missing active Compose run")?
            .pending
            .clear();
        Ok(())
    }

    fn ids(&self) -> Result<&BTreeMap<String, String>> {
        Ok(&self
            .observed
            .as_ref()
            .context("compose_incomplete: inspect the recorded resources before setup")?
            .containers)
    }
}

impl Inventory {
    /// Never hold the account inventory lock across a daemon request.
    fn persist(&self, previous: &mut Resource, binding: &Binding) -> Result<()> {
        let _lock = self.lock()?;
        let mut fresh = self
            .get(previous.id)?
            .context("missing Compose inventory")?;
        self.check_paths(fresh.id, Some(&fresh))?;
        ensure!(
            fresh.enrollment == self.enrollment
                && fresh.data == previous.data
                && fresh.generation == previous.generation
                && fresh.compose == previous.compose,
            "Compose assignment changed"
        );
        fresh.compose = Some(binding.clone());
        self.save(&fresh)?;
        *previous = fresh;
        Ok(())
    }

    fn ensure_record(
        &self,
        ws: &Workspace,
        manifest: &Manifest,
        recover: bool,
    ) -> Result<Resource> {
        let _lock = self.lock()?;
        let view = self.inspect(ws, manifest)?;
        if recover {
            return view.resource.context("missing Compose inventory");
        }
        view.allow_start()?;
        if let Some(resource) = view.resource {
            return Ok(resource);
        }
        let record = self.claim(ws, manifest, None)?;
        self.save(&record)?;
        Ok(record)
    }

    fn create(&self, record: &mut Resource, project: &Project) -> Result<Binding> {
        let mut binding = Binding::reserve_spec(record, &project.spec, project.context)?;
        let client = binding.client()?;
        let (document, configs) = project.render(&client, &binding)?;
        binding.program = Some(Program {
            digest: project.digest.clone(),
            configs,
            active: None,
        });
        // Stdin is a private, unlinked file. Only generated fields and
        // reserved labels reach Compose. Suppress project/profile discovery.
        let mut input = tempfile::tempfile_in(self.runtime(record.id))?;
        serde_json::to_writer(&input, &document)?;
        input.rewind()?;
        self.persist(record, &binding)?;
        let client = binding.client()?;
        for kind in ["container", "network", "volume"] {
            ensure!(
                client.objects(kind, &binding.project)?.is_empty(),
                "compose_conflict"
            );
        }
        client
            .execute(
                &[
                    "compose",
                    "--project-name",
                    &binding.project,
                    "--project-directory",
                    "/",
                    "--file",
                    "-",
                    "create",
                    "--pull",
                    "never",
                    "--no-build",
                    "--no-recreate",
                ],
                input.into(),
                15,
            )
            .context("compose_create: inspect the pinned project, no container was started")?;
        let scope = binding.inspect(record)?;
        binding.verify(&scope)?;
        binding.observed = Some(scope);
        self.persist(record, &binding)?;
        Ok(binding)
    }
}

const PROBE_INTERVAL: Duration = Duration::from_secs(2);

pub(in crate::machine) struct Session {
    binding: Binding,
    recovered_healthy: bool,
    probe_at: Duration,
    probe: Option<thread::JoinHandle<Result<bool>>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // The CLI capture has its own deadline. Reap it before releasing
        // owner.lock, including on a simultaneous explicit stop.
        if let Some(probe) = self.probe.take() {
            let _ = probe.join();
        }
    }
}

impl Session {
    pub fn open(
        account: &Account,
        ws: &Workspace,
        manifest: &Manifest,
        project: &Project,
        run: Uuid,
        recover: bool,
        arm: impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        Self::launch(
            &Inventory::open(account)?,
            ws,
            manifest,
            project,
            run,
            recover,
            arm,
        )
    }

    fn launch(
        inv: &Inventory,
        ws: &Workspace,
        manifest: &Manifest,
        project: &Project,
        run: Uuid,
        recover: bool,
        mut arm: impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let mut record = inv.ensure_record(ws, manifest, recover)?;
        let generation = ws.context.generation;
        ensure!(
            !run.is_nil()
                && generation > 0
                && if recover {
                    generation == record.generation
                } else {
                    generation > record.generation
                },
            "stale Compose generation"
        );
        let mut binding = match &record.compose {
            Some(binding) => binding.clone(),
            None if !recover => inv.create(&mut record, project)?,
            None => bail!("missing Compose assignment"),
        };
        let program = binding.program()?;
        let expected: std::collections::BTreeSet<_> = project.spec.started.iter().collect();
        ensure!(
            binding.context == project.context
                && !binding.cleanup_started
                && program.digest == project.digest
                && binding.ids()?.keys().eq(expected),
            "compose_changed: inspect the saved assignment before changing its engine or configuration"
        );
        let boot = process::boot_id()?;
        let (scope, states) = binding.observe(&record, !recover)?;
        binding.verify(&scope)?;
        let recovered_healthy = !recover || states.values().all(|state| state.ready);
        if recover {
            ensure!(
                program.active.as_ref().is_some_and(|a| a.run == run
                    && a.boot == boot
                    && a.generation == generation
                    && a.pending.is_empty()),
                "compose_interrupted: the original start cannot be replayed"
            );
            arm()?;
        } else {
            // After a cold boot, starting again requires fresh CLI consent
            // and the exact original engine, IDs and stopped state.
            ensure!(
                program.active.as_ref().is_none_or(|a| a.boot != boot),
                "previous Compose stop is still pending"
            );
            let client = binding.client()?;
            client.before_launch()?;
            // Record only the call about to be sent. A lost reply can
            // leave one uncertain ID, never unattempted siblings.
            for (name, state) in states {
                let started = client
                    .start(&scope.containers[&name], || {
                        arm()?;
                        let active = Activation {
                            run,
                            boot: boot.clone(),
                            generation,
                            pending: BTreeMap::from([(name.clone(), state.started)]),
                        };
                        binding.program_mut()?.active = Some(active);
                        inv.persist(&mut record, &binding)
                    })
                    .context("compose_start: inspect the recorded project")?;
                if !started {
                    // An explicit daemon rejection is final even when
                    // StartedAt remains unchanged. Stop preceding siblings.
                    binding.clear_pending()?;
                    inv.persist(&mut record, &binding)?;
                    bail!("compose_start: Docker rejected dependency {name}");
                }
            }
            binding.clear_pending()?;
            inv.persist(&mut record, &binding)?;
        }
        let deadline =
            Instant::now() + Duration::from_secs(manifest.readiness_timeout_seconds.min(30));
        // A recovered graph may already be stopping. Its first supervisor
        // tick checks stop intent and health before any process advances.
        while !recover && !binding.probe(true, deadline)? {
            arm()?;
            ensure!(Instant::now() < deadline, "Compose health check timed out");
            thread::sleep(Duration::from_millis(250));
        }
        Ok(Self {
            binding,
            recovered_healthy,
            probe_at: elapsed()? + PROBE_INTERVAL,
            probe: None,
        })
    }

    pub fn export(&self, variables: &mut BTreeMap<String, Option<String>>) -> Result<()> {
        recipe::export(self.binding.ids()?, variables);
        Ok(())
    }

    pub fn verify_stop(&self) -> Result<()> {
        // The original daemon may have restarted. An exact, stopped
        // container can still be inspected by a cleanup hook.
        self.binding
            .probe(false, Instant::now() + Duration::from_secs(5))
            .map(|_| ())
    }

    /// Return the observation time to publish with this tick. A delayed
    /// write must never make a pre-suspend health decision look current.
    pub fn tick(&mut self, observed: u64) -> Result<u64> {
        ensure!(self.recovered_healthy, "Compose dependency is unhealthy");
        let checked = ipc::stamp()?;
        if !ipc::fresh(observed) {
            // The route lease has lapsed. Discard even a completed result
            // and require a new full inspection before advancing the graph.
            if let Some(probe) = self.probe.take() {
                let _ = probe.join();
            }
            self.probe_at = elapsed()? + PROBE_INTERVAL;
            let ready = self.binding.probe(true, Instant::now() + PROBE_INTERVAL)?;
            let checked = ipc::stamp()?;
            ensure!(elapsed()? < self.probe_at, "Compose health check timed out");
            ensure!(ready, "Compose dependency is unhealthy");
            return Ok(checked);
        }
        let now = elapsed()?;
        if let Some(probe) = &self.probe {
            ensure!(now < self.probe_at, "Compose health check timed out");
            if !probe.is_finished() {
                return Ok(checked);
            }
            let ready = self
                .probe
                .take()
                .context("missing Compose health check")?
                .join()
                .map_err(|_| anyhow::anyhow!("Compose health check failed"))??;
            ensure!(ready, "Compose dependency is unhealthy");
        }
        // Keep serving the account heartbeat during slow inspections.
        // The suspend-aware deadline also bounds consumption of a result
        // that completed before the owner was paused.
        if now >= self.probe_at {
            let binding = self.binding.clone();
            let deadline = Instant::now() + PROBE_INTERVAL;
            self.probe_at = now + PROBE_INTERVAL;
            self.probe = Some(thread::Builder::new().spawn(move || binding.probe(true, deadline))?);
        }
        Ok(checked)
    }
}

/// Cleanup uses only the saved assignment. It requires neither the checkout,
/// Compose file nor environment inputs and cannot select a replacement by name.
pub(in crate::machine) fn stop(account: &Account, workspace: Uuid, run: Uuid) -> Result<()> {
    stop_in(&Inventory::open(account)?, workspace, run)
}

fn stop_in(inv: &Inventory, workspace: Uuid, run: Uuid) -> Result<()> {
    let mut record = inv.get(workspace)?.context("missing Compose inventory")?;
    let mut binding = record
        .compose
        .clone()
        .context("missing Compose assignment")?;
    ensure!(
        record.enrollment == inv.enrollment,
        "Compose enrollment changed"
    );
    let Some(active) = binding.program()?.active.as_ref() else {
        return binding.verify(&binding.inspect(&record)?);
    };
    ensure!(active.run == run, "Compose stop belongs to another run");
    let (scope, states) = binding.observe(&record, false)?;
    binding.verify(&scope)?;
    let pending = active.pending.iter().any(|(key, previous)| {
        states
            .get(key)
            .is_none_or(|state| &state.started == previous)
    });
    let mut args = vec!["container", "stop", "--timeout", "5", "--"];
    for (key, state) in states {
        if state.running {
            args.push(scope.containers[&key].as_str());
        }
    }
    if args.len() > 5 {
        binding
            .client()?
            .execute(&args, std::process::Stdio::null(), 15)?;
    }
    binding.verify(&binding.inspect(&record)?)?;
    ensure!(
        !pending,
        "compose_uncertain: inspect interrupted start before releasing the run"
    );
    binding.program_mut()?.active = None;
    inv.persist(&mut record, &binding)
}
