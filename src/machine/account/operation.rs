//! Explicit start/stop operations. The short operation lock covers intent,
//! reservation and launch. Release it before waiting for readiness so a down
//! can always stop even a blocked setup hook.
use super::{
    Agent,
    catalog::{self, Catalog, Item, Launch},
    owner::{self, Phase, Report},
};
use crate::{
    environment::logs,
    machine::{
        data,
        edge::{
            protocol::{Action, Applied},
            store,
        },
        ipc,
        policy::Account,
    },
    process,
    state::private::{self, Lock},
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Path(PathBuf),
    Id(Uuid),
}

impl Target {
    pub fn get(&self, db: &Catalog) -> Result<Item> {
        match self {
            Self::Id(id) => db.get(*id),
            Self::Path(source) => {
                let Some(item) = db.by_path(source)? else {
                    db.check_move(source)?;
                    bail!("not_started: review with parcela init, then run parcela up");
                };
                item.checkout.validate()?;
                Ok(item)
            }
        }
    }
}

pub fn tail(account: &Account, id: Uuid, name: Option<&str>, lines: usize) -> Result<Value> {
    ensure!(lines <= 1000, "at most 1000 log lines per service");
    let root = catalog::runtime(account, id);
    private::existing_directory(&root)?;
    let dir = logs::directory(&root);
    let mut services = BTreeMap::new();
    let names = logs::names(&dir)?
        .into_iter()
        .filter(|s| name.is_none_or(|n| n == s))
        .collect::<Vec<_>>();
    ensure!(names.len() <= 128, "too many logs, select one service");
    // Leave room for JSON escaping, line boundaries and lossy UTF-8.
    let budget = 32 * 1024 / names.len().max(1);
    for service in names {
        services.insert(
            service.clone(),
            logs::bounded_tail(&dir, &service, lines, budget)?,
        );
    }
    ensure!(name.is_none() || !services.is_empty(), "unknown service");
    Ok(json!(services))
}

/// Only these per-workspace reads may degrade into an uncertain status row.
/// Keep errors bounded and private. A parser error can quote arbitrary file
/// contents, including the original project document.
pub(super) struct Evidence {
    run: Option<Uuid>,
    launch: Option<Launch>,
    pub(super) report: Option<Report>,
    stopping: bool,
    pub(super) previous_stop: Option<String>,
}

impl Evidence {
    fn require_no_previous_stop(&self) -> Result<()> {
        if let Some(next) = &self.previous_stop {
            bail!("previous_stop_pending: {next}");
        }
        Ok(())
    }

    /// The edge may still hold a grant when the saved records become
    /// unreadable. Ending that grant never depends on this check.
    pub(super) fn for_action(account: &Account, item: &Item) -> Result<()> {
        let evidence = Self::read(account, item)?;
        evidence.require_no_previous_stop()?;
        ensure!(
            evidence
                .report
                .is_none_or(|report| report.phase != Phase::Uncertain),
            "cleanup_uncertain: inspect the supervisor and logs"
        );
        if item.lease.is_some() {
            ensure!(
                item.activated_boot.is_some() && evidence.launch.is_some(),
                "recovering_preparation"
            );
        }
        Ok(())
    }

    pub(super) fn read(account: &Account, item: &Item) -> Result<Self> {
        let root = catalog::runtime(account, item.checkout.id);
        let launch = Launch::read(account, item)
            .map_err(|_| anyhow!("cleanup_uncertain: cannot read saved launch"))?
            .filter(|l| item.lease.is_none_or(|id| id == l.allocation.run));
        let run = item
            .lease
            .or_else(|| launch.as_ref().map(|l| l.allocation.run));
        let report = Report::saved(&root)
            .map_err(|_| anyhow!("cleanup_uncertain: cannot read saved supervisor"))?
            .filter(|r| Some(r.run) == run);
        let stop = owner::stop_request(&root)
            .map_err(|_| anyhow!("cleanup_uncertain: cannot read saved stop request"))?;
        let mut previous_stop = None;
        if let Some(boot) = &item.activated_boot {
            let launch = launch
                .as_ref()
                .context("cleanup_uncertain: missing saved launch")?;
            let report = report
                .as_ref()
                .context("cleanup_uncertain: missing saved supervisor")?;
            ensure!(
                &launch.boot == boot
                    && report.owner.recorded_on(boot)
                    && item.retiring == launch.teardown.is_some(),
                "cleanup_uncertain: missing or mismatched saved supervisor or launch"
            );
            if boot != &process::boot_id()? {
                previous_stop = report.previous_stop(launch)?;
            }
        }
        Ok(Self {
            run,
            launch,
            report,
            stopping: run.is_some() && stop == run,
            previous_stop,
        })
    }
}

pub fn stopped_locks(account: &Account, id: Uuid) -> Result<(Lock, Lock)> {
    let root = catalog::runtime(account, id);
    let op = Lock::acquire(&root.join("operation.lock"))?;
    let owner = Lock::acquire(&root.join("owner.lock"))?;
    let item = Catalog::open(account, false)?.get(id)?;
    ensure!(
        item.lease.is_none(),
        "stop the workspace before managing its data"
    );
    Evidence::read(account, &item)?;
    Ok((op, owner))
}

// Recovery briefly owns the operation lock until the new owner registers.
// A failed owner also publishes its last report just before dropping its lock.
// Let a stop cross either handoff, then recheck the exact run under the lock.
async fn stop_lock(path: &Path) -> Result<Lock> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(lock) = Lock::try_acquire(path)? {
            return Ok(lock);
        }
        ensure!(
            Instant::now() < deadline,
            "operation_busy: inspect parcela status before retrying"
        );
        sleep(Duration::from_millis(25)).await;
    }
}

pub(super) enum LaunchFrom<'a> {
    Terminal(Option<super::TerminalTools>),
    Dashboard(Box<super::dashboard::Stamp>, &'a str),
}

/// The configuration the owner last started. The dashboard reviews commands
/// again only after they change.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Started {
    digest: String,
}

impl Started {
    fn record(root: &Path, document: &str) -> Result<()> {
        let digest = crate::machine::policy::digest(document.as_bytes());
        private::write_json(&root.join("started.json"), &Self { digest })
    }

    pub(super) fn matches(root: &Path, digest: &str) -> Result<bool> {
        Ok(catalog::optional::<Self>(&root.join("started.json"))?
            .is_some_and(|started| started.digest == digest))
    }
}

pub(super) struct Start {
    pub id: Uuid,
    pub run: Uuid,
    pub warning: Option<&'static str>,
}

/// A failed service and a temporarily missing route both leave a live
/// workspace unavailable. Keep the distinction off the wire.
struct Status {
    row: Value,
    service_failed: bool,
    oldest_proof: u64,
}

impl Status {
    fn ready(
        self,
        run: Uuid,
        began: u64,
        unavailable: &mut Option<Instant>,
    ) -> Result<Option<Value>> {
        let row = self.row;
        ensure!(row["run"] == json!(run), "run_changed");
        let reason = row["reason"].as_str();
        if self.service_failed {
            bail!(
                "{}. {}",
                reason.unwrap_or("service failed"),
                row["next"].as_str().unwrap_or_default()
            );
        }
        match row["state"].as_str() {
            // A newly requested wait must see a subsequent owner heartbeat
            // and edge acknowledgment, even if both old leases still look live.
            Some("ready") if self.oldest_proof > began => {
                return Ok(Some(row));
            }
            Some("failed" | "stopped" | "stopping" | "uncertain") => {
                bail!("{}", reason.unwrap_or("run stopped before readiness"))
            }
            Some("unavailable") => {
                ensure!(
                    unavailable.get_or_insert_with(Instant::now).elapsed()
                        < Duration::from_secs(12),
                    "{}: inspect parcela doctor and parcela -w {} status",
                    reason.unwrap_or("route_unavailable"),
                    row["workspace"].as_str().context("missing workspace")?
                );
            }
            _ => *unavailable = None,
        }
        Ok(None)
    }
}

impl Agent {
    pub(super) async fn start(&self, target: &Target, request: LaunchFrom<'_>) -> Result<Start> {
        let mut db = Catalog::open(&self.account, true)?;
        let item = match target {
            // An active lease belongs to the verified checkout, even while
            // the owner is editing its manifest. Only a new start parses it.
            Target::Path(source) => match db.by_path(source)? {
                Some(registered) => registered,
                None => {
                    let (policy, _) = self.enrolled()?;
                    let settings = super::Settings::load(policy.account(self.account.uid)?)?;
                    db.register_at(source, None, settings.data_home)?
                }
            },
            Target::Id(id) => db.get(*id)?,
        };
        let id = item.checkout.id;
        let root = catalog::runtime(&self.account, id);
        private::directory(&root)?;
        let _op = Lock::acquire(&root.join("operation.lock"))?;
        let fresh = db.get(id)?;
        ensure!(
            item.checkout == fresh.checkout,
            "workspace_changed: inspect parcela -w {id} status"
        );
        let item = fresh;
        item.require_live_registration()?;
        let evidence = Evidence::read(&self.account, &item)?;
        evidence.require_no_previous_stop()?;
        if let Some(run) = item.lease {
            ensure!(
                matches!(request, LaunchFrom::Terminal(_)),
                "a run is already active, refresh the dashboard"
            );
            ensure!(!evidence.stopping, "stop_in_progress");
            let report = evidence.report.context("recovering_preparation")?;
            ensure!(!report.phase.done(), "cleanup_pending");
            item.checkout.validate()?;
            let launch = evidence.launch.context("recovering_preparation")?;
            let unchanged = catalog::document(&item.checkout.source)
                .is_ok_and(|text| text == launch.document)
                && super::inputs::Inputs::resolve(&root, &item.checkout.source, None)
                    .is_ok_and(|inputs| inputs.fingerprint == launch.inputs);
            return Ok(Start {
                id, run,
                warning: (!unchanged).then_some(
                    "Already running with the saved plan. Check parcela.yaml and private inputs before the next start."
                ),
            });
        }
        let guard = Lock::acquire(&root.join("owner.lock"))?;
        let source = &item.checkout.source;
        let (mut inputs, terminal, teardown, digest) = match request {
            LaunchFrom::Terminal(tools) => {
                let terminal = tools.filter(|tools| tools.matches(source));
                let inputs = super::inputs::Inputs::resolve(&root, source, terminal.as_ref())?;
                (inputs, terminal, None, None)
            }
            LaunchFrom::Dashboard(stamp, digest) => {
                let inputs = super::inputs::Inputs::resolve(&root, source, None)?;
                inputs.check(&stamp.inputs)?;
                let teardown = stamp.teardown.clone();
                stamp.begin(self, &item).await?;
                (inputs, None, teardown, Some(digest))
            }
        };
        let (document, manifest) = item.checkout.confirmed(digest)?;
        if teardown.is_none() {
            Started::record(&root, &document)?;
        }
        ensure!(
            digest.is_none() || manifest.compose().is_none(),
            "compose_cli_required: review the Compose file and start from the owner terminal"
        );
        let project = data::compose::Project::read(
            &item.checkout.resource(),
            &manifest,
            &inputs.launch.environment,
        )?;
        let run = Uuid::new_v4();
        let mut plan = item.checkout.plan(&manifest, run);
        if let Some(review) = &teardown {
            let _lock = data::authorize_teardown(
                &self.account,
                &item.checkout.resource(),
                &manifest,
                review,
            )?;
            plan.services.clear();
            plan.ports.clear();
        } else {
            data::preflight(&self.account, &item.checkout.resource(), &manifest)?;
        }
        let (policy, _) = self.enrolled()?;
        let current = policy.account(self.account.uid)?;
        let settings = super::Settings::load(current)?;
        db.reserve(id, run, settings.max_runs)?;
        drop(db);
        let prepared = async {
            let Applied::Allocation(allocation) = self.link.request(Action::Prepare(plan)).await?
            else {
                bail!("unexpected_prepare_result")
            };
            ensure!(
                allocation.run == run && allocation.workspace == id,
                "allocation_changed"
            );
            let (machine, _) = self.enrolled()?;
            let enrolled = machine.account(self.account.uid)?;
            #[cfg(not(all(target_os = "linux", feature = "native-tailnet")))]
            let tailnet_candidates = BTreeMap::new();
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            let tailnet_candidates = {
                let mut origins = BTreeMap::new();
                if let Some(network) = machine
                    .tailnet
                    .as_ref()
                    .filter(|p| p.apps.contains(&enrolled.id))
                {
                    for (service, (name, _)) in &allocation.endpoints {
                        origins.insert(
                            service.clone(),
                            name.tailnet(enrolled.id, network)?.url(443),
                        );
                    }
                }
                origins
            };
            let launch = Launch {
                checkout: item.checkout,
                allocation,
                local_port: self.port,
                lan_port: Some(self.lan_port),
                default_service: manifest
                    .default_service
                    .clone()
                    .filter(|_| teardown.is_none()),
                lan_candidate: enrolled.allow_lan,
                tailnet_candidates,
                document,
                inputs: inputs.fingerprint,
                teardown,
                compose_digest: project.as_ref().map(|p| p.digest.clone()),
                boot: process::boot_id()?,
            };
            launch.candidates(&mut inputs.launch)?;
            launch
                .graph(
                    project.as_ref().map_or(&manifest, |p| &p.host),
                    &root,
                    &inputs.launch,
                    false,
                )
                .with_context(|| {
                    format!(
                        "review project settings and private inputs at {}",
                        super::inputs::path(&root).display()
                    )
                })?;
            for (name, _) in launch.allocation.endpoints.values() {
                store::endorse(&self.account, self.issuer_uid, name, false)?;
            }
            launch.save(&self.account)?;
            if let Some(tools) = terminal
                && inputs.launch.tool_path.is_some()
            {
                tools.save(&root)?;
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        drop(guard);
        if let Err(error) = prepared {
            if self.link.finish(run).await.is_ok() {
                Catalog::open(&self.account, true)?.release(id, run)?;
            }
            return Err(error);
        }
        self.spawn_owner(id, run, false).await?;
        Ok(Start {
            id,
            run,
            warning: None,
        })
    }

    pub async fn spawn_owner(&self, id: Uuid, run: Uuid, recover: bool) -> Result<()> {
        let identity = owner::spawn(&self.account, id, run, recover)?;
        let root = catalog::runtime(&self.account, id);
        timeout(Duration::from_secs(4), async {
            loop {
                if Report::load(&root, run)?.is_some_and(|r| r.owner == identity) {
                    return Ok::<(), anyhow::Error>(());
                }
                ensure!(identity.alive(), "owner_start_failed");
                sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .context("owner_start_timeout")?
    }

    /// An explicit owner decision for one stranded run. Do not leave a
    /// reusable authorization behind if the edge or the agent goes away.
    pub(super) async fn confirm_previous_stop(&self, target: &Target, run: Uuid) -> Result<Value> {
        let item = target.get(&Catalog::open(&self.account, false)?)?;
        let id = item.checkout.id;
        let root = catalog::runtime(&self.account, id);
        let _op = stop_lock(&root.join("operation.lock")).await?;
        let fresh = Catalog::open(&self.account, false)?.get(id)?;
        ensure!(
            item.checkout == fresh.checkout && item.lease == Some(run) && fresh.lease == Some(run),
            "run_changed"
        );
        let _pin = Lock::try_acquire(&root.join("owner.lock"))?.context("owner_busy")?;
        let evidence = Evidence::read(&self.account, &fresh)?;
        ensure!(
            evidence.previous_stop.is_some(),
            "no pending stop from a previous boot"
        );
        let mut report = evidence.report.context("missing supervisor evidence")?;
        let launch = evidence.launch.context("missing saved launch")?;
        ensure!(
            matches!(self.link.request(Action::Close(run)).await?, Applied::Done),
            "close_pending"
        );
        // Recheck the pinned assignment even if a prior attempt finished
        // Compose cleanup but lost the final catalog write.
        if launch.compose_digest.is_some() {
            let account = self.account.clone();
            tokio::task::spawn_blocking(move || data::compose::stop(&account, id, run)).await??;
        }
        launch.verify_active(&self.account)?;
        self.link.finish(run).await?;
        report.confirm_previous_stop(&root)?;
        let released = {
            let db = Catalog::open(&self.account, true)?;
            db.release(id, run)?;
            db.get(id)?
        };
        let mut status = self.view(&released).await?;
        status["warning"] =
            json!("Owner confirmed cleanup after reboot. No service stops were replayed.");
        Ok(status)
    }

    pub(super) async fn down(
        &self,
        target: &Target,
        expected: Option<Uuid>,
        approval: Option<super::dashboard::Stamp>,
    ) -> Result<Value> {
        let item = target.get(&Catalog::open(&self.account, false)?)?;
        let id = item.checkout.id;
        let root = catalog::runtime(&self.account, id);
        let run = {
            let _op = stop_lock(&root.join("operation.lock")).await?;
            let order = self.publications.lock().await;
            let fresh = Catalog::open(&self.account, false)?.get(id)?;
            ensure!(
                item.checkout == fresh.checkout,
                "workspace_changed: inspect parcela -w {id} status"
            );
            ensure!(expected.is_none() || expected == fresh.lease, "run_changed");
            let evidence = Evidence::read(&self.account, &fresh)?;
            evidence.require_no_previous_stop()?;
            let Some(run) = fresh.lease else {
                drop(order);
                return self.view(&fresh).await;
            };
            ensure!(item.lease == Some(run), "run_changed");
            let phase = evidence.report.map(|r| r.phase);
            ensure!(
                phase != Some(Phase::Uncertain),
                "cleanup_uncertain: inspect the saved process identities"
            );
            let retry = phase == Some(Phase::CleanupFailed);
            ensure!(
                !retry || expected == Some(run),
                "cleanup_failed: review the previous stop and retry with --if-run {run}"
            );
            if let Some(stamp) = approval {
                stamp.begin(self, &fresh).await?;
            } else {
                Catalog::open(&self.account, true)?.advance(id, fresh.revision)?;
            }
            // Cancel the private streams before sending the stop to the owner.
            // Persist the intent even when the shared service is offline.
            self.routes.write().expect("routes").close(run);
            // A completed owner is waiting only for edge release. A new
            // stop marker would misreport a finished hook as cancelled.
            if !phase.is_some_and(Phase::done) {
                owner::stop(&root, run)?;
            }
            // A disconnected edge still permits local stop. A known
            // outstanding network withdrawal must remain visible.
            if let Err(error) = self.link.request(Action::Close(run)).await
                && matches!(
                    error.to_string().as_str(),
                    "mdns_withdrawal_pending"
                        | "drain_pending"
                        | "tailnet_withdrawal_pending"
                        | "tailnet_withdrawal_failed"
                )
            {
                return Err(error);
            }
            drop(order);
            if retry {
                drop(stop_lock(&root.join("owner.lock")).await?);
                self.spawn_owner(id, run, true).await?;
            }
            run
        };
        let start = Instant::now();
        loop {
            let item = Catalog::open(&self.account, false)?.get(id)?;
            if item.lease != Some(run) {
                ensure!(item.lease.is_none(), "run_changed");
                return self.view(&item).await;
            }
            if let Some(report) = Evidence::read(&self.account, &item)?.report {
                ensure!(
                    report.phase != Phase::Uncertain,
                    "cleanup_uncertain: inspect the saved process identities"
                );
                ensure!(
                    report.phase != Phase::CleanupFailed,
                    "cleanup_failed: {}. Inspect logs and retry with --if-run {run}",
                    report.error.as_deref().unwrap_or("stop failed")
                );
                // A slow stop hook can finish after the offline grace period.
                // When the edge is reachable, wait for Finish and catalog
                // release so an immediate up cannot race the previous run.
                if report.phase.done()
                    && start.elapsed() > Duration::from_secs(2)
                    && !self.routes.read().expect("routes").edge_available()
                {
                    return self.view(&item).await;
                }
            }
            ensure!(
                start.elapsed() < Duration::from_secs(150),
                "stop_pending: inspect parcela status"
            );
            sleep(Duration::from_millis(75)).await;
        }
    }

    pub async fn wait(&self, id: Uuid, run: Uuid) -> Result<Value> {
        let began = ipc::stamp()?;
        let mut unavailable = None;
        loop {
            let item = Catalog::open(&self.account, false)?.get(id)?;
            ensure!(item.lease.is_none_or(|latest| latest == run), "run_changed");
            if let Some(row) = self
                .status(&item)
                .await?
                .ready(run, began, &mut unavailable)?
            {
                return Ok(row);
            }
            sleep(Duration::from_millis(125)).await;
        }
    }

    pub async fn view(&self, item: &Item) -> Result<Value> {
        Ok(self.status(item).await?.row)
    }

    async fn status(&self, item: &Item) -> Result<Status> {
        self.statuses(std::slice::from_ref(item))
            .await?
            .pop()
            .context("missing status")
    }

    pub(super) async fn views(&self, items: &[Item]) -> Result<Vec<Value>> {
        Ok(self
            .statuses(items)
            .await?
            .into_iter()
            .map(|s| s.row)
            .collect())
    }

    /// A dashboard poll must not pin a runtime thread on a single checkout
    /// or compete with the independent pool that renews live routes. Keep
    /// the catalog order even when observations finish out of order.
    async fn statuses(&self, items: &[Item]) -> Result<Vec<Status>> {
        let mut rows = Vec::with_capacity(items.len());
        for group in items.chunks(32) {
            let account = self.account.clone();
            let (observed, _) = self
                .status_reads
                .lock()
                .await
                .collect(group.to_vec(), move |item| {
                    let id = item.checkout.id;
                    let read = Evidence::read(&account, item).map(|evidence| {
                        let root = catalog::runtime(&account, id);
                        let alive = evidence.report.as_ref().is_some_and(|r| r.alive(&root));
                        (evidence, alive, item.checkout.state())
                    });
                    Ok(Some((id, read)))
                })
                .await?;
            let mut observed = observed
                .into_iter()
                .collect::<std::collections::HashMap<_, _>>();
            for item in group {
                rows.push(match observed.remove(&item.checkout.id) {
                    Some(Ok((evidence, alive, state))) => {
                        self.describe(item, evidence, alive, state)?
                    }
                    Some(Err(error)) => self.uncertain(item, &error.to_string())?,
                    None => {
                        self.uncertain(item, "status_unavailable: checkout inspection timed out")?
                    }
                });
            }
        }
        Ok(rows)
    }

    fn uncertain(&self, item: &Item, reason: &str) -> Result<Status> {
        // A lost launch or owner report cannot authorize a stop. The catalog
        // still identifies the exact run whose sharing the owner can end.
        let checkout = &item.checkout;
        let id = checkout.id;
        let mut next = format!("Inspect saved records and run parcela -w {id} logs");
        if let Some(run) = item.lease {
            next.push_str(&format!(
                ". To withdraw any sharing, run parcela -w {id} unshare --if-run {run}"
            ));
        }
        let row = json!({
            "schema":1,"account":self.account.alias,"workspace":checkout.id,"name":checkout.label,
            "path":checkout.source,"project":checkout.project_id,"role":checkout.role,"vcs":checkout.vcs,
            "data_location": if checkout.data_home.is_some() {"home"} else {"installation"},
            "active":item.lease.is_some(),"run":item.lease,"revision":item.revision,
            "state":"uncertain","reason":reason,"ready":false,"application_ready":false,
            "endpoints":[],"shares":[],"services":null,"ports":null,"waiting":null,
            "generation":null,"owner_pid":null,"release_pending":false,"cleanup_failed":false,
            "observed_ms":ipc::stamp()?,"agent_pid":std::process::id(),
            "next":next
        });
        Ok(Status {
            row,
            service_failed: false,
            oldest_proof: 0,
        })
    }

    fn describe(
        &self,
        item: &Item,
        evidence: Evidence,
        owner_alive: bool,
        checkout_state: &str,
    ) -> Result<Status> {
        if let Some(next) = evidence.previous_stop {
            let mut status = self.uncertain(
                item,
                "previous_stop_pending: cleanup needs confirmation after reboot",
            )?;
            status.row["next"] = Value::String(next);
            return Ok(status);
        }
        let checkout = &item.checkout;
        let root = catalog::runtime(&self.account, checkout.id);
        let run = evidence.run;
        let launch = evidence.launch.as_ref();
        let report = evidence.report.map(Report::for_status);
        let report = report.as_ref();
        let phase = report.map(|r| r.phase);
        if phase == Some(Phase::Uncertain) {
            return self.uncertain(
                item,
                "cleanup_uncertain: inspect the saved process identities",
            );
        }
        let alive = owner_alive && report.is_some_and(|r| ipc::fresh(r.observed));
        let active = item.lease.is_some();
        let details = report.filter(|r| r.displayable());
        let failed = details.and_then(Report::failed_service);
        let mut reason = details.and_then(Report::reason);
        let stop = evidence.stopping;
        let routes = self.routes.read().expect("routes");
        let application_ready =
            active && launch.is_some() && !stop && alive && phase == Some(Phase::Ready);
        let mut ready = application_ready;
        let mut oldest_proof = report.map_or(0, |r| r.observed);
        let mut endpoints = Vec::new();
        let shares: Vec<_> = routes
            .shares
            .iter()
            .filter(|s| Some(s.run) == item.lease)
            .cloned()
            .collect();
        if let Some(launch) = launch {
            // Commands keep their approved launch inputs. The reserved host
            // in status always uses the current installation's listener.
            for endpoint in launch.services_at(self.port) {
                let route = if let Some(live) = report.filter(|_| active && !stop && alive) {
                    let (state, observed) = routes.state(
                        live,
                        &endpoint.service,
                        u64::try_from(launch.allocation.generation)?,
                    );
                    oldest_proof = oldest_proof.min(observed);
                    state
                } else if active && !stop {
                    "owner_unavailable"
                } else {
                    "stopped"
                };
                if route != "published" && phase == Some(Phase::Ready) {
                    ready = false;
                    if reason.is_none() {
                        reason = Some(route.to_owned());
                    }
                }
                endpoints.push(json!({"service":endpoint.service,"hostname":endpoint.hostname,"url":endpoint.public_url,
                    "backend_port":endpoint.backend_port,"route":route,"transport":"loopback","admission":"local",
                    "lan_candidate":launch.lan_candidate,"tailnet_candidate":launch.tailnet_candidates.get(&endpoint.service),"remote_verified":false}));
            }
        }
        let state = if item.retiring && !active {
            reason = Some("retirement_pending".into());
            "stopped"
        } else if matches!(phase, Some(Phase::Failed | Phase::CleanupFailed)) {
            "failed"
        } else if !active || phase == Some(Phase::Stopped) {
            "stopped"
        } else if stop || phase == Some(Phase::Stopping) {
            "stopping"
        } else if ready {
            "ready"
        } else if phase.is_none() {
            // A failed Prepare can leave an intent with no supervisor when
            // Finish also loses the edge. Bound the wait until it reconnects.
            reason = Some("preparation_pending".into());
            "unavailable"
        } else if phase == Some(Phase::Starting) && !alive {
            // Setup hooks may run indefinitely, but the supervisor still
            // sends heartbeats. Give a replacement the normal grace period.
            reason = Some("owner_unavailable".into());
            "unavailable"
        } else if matches!(phase, Some(Phase::Ready | Phase::Degraded)) {
            if reason.is_none() {
                reason = Some(
                    if report.is_some_and(|r| r.replacing.is_some()) {
                        "service_restarting"
                    } else {
                        "service_unhealthy"
                    }
                    .into(),
                );
            }
            "unavailable"
        } else {
            "starting"
        };
        if reason.is_none() && active && phase.is_some_and(Phase::done) {
            reason = Some("release_pending".into());
        }
        if reason.is_none() && report.is_some() && details.is_none() {
            reason = Some("status_details_omitted: inspect the workspace logs".into());
        }
        let teardown = launch.filter(|l| l.teardown.is_some()).map(|_| {
            match (phase, report.and_then(|r| r.teardown_exit)) {
                (Some(Phase::Stopped), Some(0)) => "completed",
                (Some(Phase::Failed), Some(code)) if code != 0 => "failed",
                (Some(Phase::Starting), _) if active && alive => "running",
                (Some(Phase::Stopping), _) if active => "stopping",
                _ => "unconfirmed",
            }
        });
        let processes = details.and_then(Report::services);
        let last_ack = routes.last_ack;
        drop(routes);
        // Status may describe a sibling checkout or the whole account.
        // A command copied from it must keep the original target and must
        // never stop a run that replaced the one shown here.
        let target = format!("parcela -w {}", checkout.id);
        let verified = checkout_state == "verified";
        let next = match (item.lease, failed) {
            (Some(_), _) if phase.is_none() => {
                format!("Run parcela doctor, then {target} status after the edge reconnects")
            }
            (None, _) if item.retiring => "Finish retirement in the dashboard".into(),
            (_, Some(service)) => {
                let name = service.name();
                let logs = format!("{target} logs {name}");
                if state == "unavailable"
                    && verified
                    && alive
                    && service.restartable()
                    && report.is_some_and(|r| r.replacing.is_none())
                {
                    format!("{logs}. To restart {name}, open this workspace in parcela ui")
                } else {
                    logs
                }
            }
            (Some(id), _)
                if teardown.is_some()
                    || ready
                    || !verified
                    || phase == Some(Phase::CleanupFailed) =>
            {
                format!("{target} down --if-run {id}")
            }
            (Some(_), _) => format!("{target} logs"),
            (None, _) if !verified => format!("If the checkout moved, run {target} reconnect PATH"),
            (None, _) if phase == Some(Phase::Failed) => format!("{target} logs"),
            (None, _) => format!("{target} up"),
        };
        let row = json!({"schema":1,"account":self.account.alias,"workspace":checkout.id,"name":checkout.label,
            "path":checkout.source,"project":checkout.project_id,"role":checkout.role,"vcs":checkout.vcs,
            "data_location": if checkout.data_home.is_some() {"home"} else {"installation"},
            "teardown":teardown,"teardown_error":teardown.and_then(|_| details?.error.as_deref()),
            "active":active,"application_ready":application_ready,"revision":item.revision,"cleanup_failed":phase==Some(Phase::CleanupFailed),
            "run":run,"generation":launch.map(|l|l.allocation.generation),"state":state,"ready":ready,
            "observed_ms":ipc::stamp()?,"reason":reason,"endpoints":endpoints,
            "environment_file":super::inputs::path(&root),
            "ports":launch.map(|l|&l.allocation.ports),"services":processes,
            "waiting":details.map(|r|&r.waiting),"owner_pid":report.filter(|_|alive).map(|r|r.owner.pid),
            "last_renewal_ms":last_ack,"agent_pid":std::process::id(),"release_pending":active&&phase.is_some_and(Phase::done),
            "shares":shares,"next":next, "checkout_state":checkout_state
        });
        Ok(Status {
            row,
            service_failed: failed.is_some(),
            oldest_proof,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, fs::Permissions, os::unix::fs::PermissionsExt};

    fn registered() -> Result<(tempfile::TempDir, Agent, Uuid)> {
        let home = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let state = home.path().canonicalize()?;
        let mut machine = crate::machine::policy::tests::fixture();
        machine.accounts[0].fixture_state = Some(state.clone());
        let agent = Agent::new(machine.accounts[0].clone(), machine);
        let account = &agent.account;
        fs::write(
            state.join("parcela.yaml"),
            "version: 1\nproject: demo\nservices:\n  worker: {command: 'echo hello'}\n",
        )?;
        let id = super::super::register(account, &state, None)?;
        Ok((home, agent, id))
    }

    fn interrupted(agent: &Agent, id: Uuid, boot: String) -> Result<(Launch, Value)> {
        let db = Catalog::open(&agent.account, true)?;
        let run = Uuid::new_v4();
        db.intent(id, run)?;
        let launch = Launch {
            checkout: db.get(id)?.checkout,
            allocation: store::Allocation {
                workspace: id,
                run,
                generation: 1,
                endpoints: Default::default(),
                ports: Default::default(),
            },
            local_port: 1443,
            lan_port: None,
            default_service: None,
            lan_candidate: false,
            tailnet_candidates: Default::default(),
            document: "version: 1\nproject: demo\nservices:\n  worker: {command: start, stop: PRIVATE_STOP}\n".into(),
            inputs: None,
            compose_digest: None,
            teardown: None,
            boot,
        };
        launch.save(&agent.account)?;
        let root = catalog::runtime(&agent.account, id);
        let lock = Lock::acquire(&root.join("owner.lock"))?;
        let mut report = json!(Report::starting(run, &lock)?);
        report["owner"]["boot"] = json!(launch.boot);
        report["phase"] = json!("ready");
        report["children"]["worker"] = json!({"identity": report["owner"], "restarts": 0});
        private::write_json(&root.join("owner.json"), &report)?;
        db.activate(id, run, &launch.boot, false)?;
        Ok((launch, report))
    }

    #[tokio::test]
    async fn previous_stop_requires_a_fresh_owner_decision_for_this_run() -> Result<()> {
        let (_home, agent, id) = registered()?;
        let (launch, mut report) = interrupted(&agent, id, Uuid::new_v4().to_string())?;
        let run = launch.allocation.run;
        let root = catalog::runtime(&agent.account, id);
        let db = Catalog::open(&agent.account, true)?;
        let target = Target::Id(id);
        let next = format!("parcela -w {id} down --if-run {run} --confirm-previous-stop");
        for phase in ["ready", "stopping", "cleanup_failed", "uncertain"] {
            report["phase"] = json!(phase);
            private::write_json(&root.join("owner.json"), &report)?;
            agent.reconcile(db.get(id)?, false).await?;
            let status = agent.view(&db.get(id)?).await?;
            assert_eq!(status["state"], "uncertain");
            assert!(status["next"].as_str().unwrap().contains(&next));
            assert!(status["next"].as_str().unwrap().contains("worker"));
            assert!(!status.to_string().contains("PRIVATE_STOP"));
            let err = timeout(Duration::from_secs(1), agent.down(&target, Some(run), None))
                .await?
                .unwrap_err();
            assert!(err.to_string().contains(&next));
            assert_eq!(owner::stop_request(&root)?, None);
        }
        let stale = agent
            .confirm_previous_stop(&target, Uuid::new_v4())
            .await
            .unwrap_err();
        assert_eq!(stale.to_string(), "run_changed");
        assert_eq!(db.get(id)?.lease, Some(run));
        assert_eq!(
            private::read_json::<Value>(&root.join("owner.json"))?,
            report
        );

        // The same run ID is insufficient if any recorded process is
        // from this boot, or the pinned launch was replaced.
        report["children"]["worker"]["identity"]["boot"] = json!(process::boot_id()?);
        private::write_json(&root.join("owner.json"), &report)?;
        let err = agent.confirm_previous_stop(&target, run).await.unwrap_err();
        assert!(err.to_string().contains("inconsistent boot"));
        let row = agent.view(&db.get(id)?).await?;
        assert!(
            !row["next"]
                .as_str()
                .unwrap()
                .contains("--confirm-previous-stop")
        );
        private::write_json(&root.join("run.json"), &json!({}))?;
        let err = agent.confirm_previous_stop(&target, run).await.unwrap_err();
        assert!(err.to_string().contains("saved launch"));
        assert_eq!(db.get(id)?.lease, Some(run));
        Ok(())
    }

    #[tokio::test]
    async fn previous_stop_never_overrides_current_boot_evidence() -> Result<()> {
        let (_home, agent, id) = registered()?;
        let (launch, _) = interrupted(&agent, id, process::boot_id()?)?;
        let run = launch.allocation.run;
        let err = agent
            .confirm_previous_stop(&Target::Id(id), run)
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("no pending stop from a previous boot")
        );
        assert_eq!(
            Catalog::open(&agent.account, false)?.get(id)?.lease,
            Some(run)
        );
        Ok(())
    }

    #[test]
    fn previous_stop_distinguishes_compose_teardown_and_completed_commands() -> Result<()> {
        let (_home, agent, id) = registered()?;
        let (mut launch, mut saved) = interrupted(&agent, id, Uuid::new_v4().to_string())?;
        let report: Report = serde_json::from_value(saved.clone())?;
        launch.teardown = Some("review".into());
        assert!(report.previous_stop(&launch)?.is_none());
        launch.teardown = None;
        saved["children"]["worker"]["stopped"] = json!(true);
        let report: Report = serde_json::from_value(saved.clone())?;
        assert!(report.previous_stop(&launch)?.is_none());
        saved["compose_owed"] = json!(true);
        let report: Report = serde_json::from_value(saved)?;
        assert!(report.previous_stop(&launch).is_err());
        launch.compose_digest = Some("pinned".into());
        let advice = report.previous_stop(&launch)?.unwrap();
        assert!(advice.contains("Compose") && !advice.contains("worker"));
        launch.document.clear();
        assert!(report.previous_stop(&launch).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn previous_stop_does_not_turn_an_interrupted_release_into_a_stop_receipt() -> Result<()>
    {
        let (_home, agent, id) = registered()?;
        let (mut launch, saved) = interrupted(&agent, id, Uuid::new_v4().to_string())?;
        let run = launch.allocation.run;
        let db = Catalog::open(&agent.account, true)?;
        let root = catalog::runtime(&agent.account, id);
        let mut report: Report = serde_json::from_value(saved)?;
        report.confirm_previous_stop(&root)?;
        let saved = Report::load(&root, run)?.unwrap();
        assert!(!saved.children["worker"].stopped);
        assert!(
            agent.view(&db.get(id)?).await?["next"]
                .as_str()
                .unwrap()
                .contains("--confirm-previous-stop")
        );
        launch.compose_digest = Some("pinned".into());
        assert!(saved.previous_stop(&launch)?.unwrap().contains("Compose"));
        db.release(id, run)?;
        let status = agent.view(&db.get(id)?).await?;
        assert_eq!(status["state"], "stopped");
        assert_eq!(status["active"], false);
        assert!(status["reason"].is_null());
        Ok(())
    }

    #[tokio::test]
    async fn damaged_history_blocks_changes_without_masking_registry_errors() -> Result<()> {
        let (home, agent, id) = registered()?;
        let state = home.path().canonicalize()?;
        let account = &agent.account;
        let root = catalog::runtime(account, id);
        let malformed = json!({"PRIVATE_FIELD": true});
        for name in ["run.json", "owner.json", "stop.json"] {
            let path = root.join(name);
            private::write_json(&path, &malformed)?;
            let row = &agent.list().await?[0];
            assert_eq!(row["workspace"], json!(id));
            assert_eq!(row["state"], "uncertain");
            assert_eq!(row["active"], false);
            assert!(row["run"].is_null());
            assert!(!row.to_string().contains("PRIVATE_FIELD"));
            assert!(stopped_locks(account, id).is_err());
            assert_eq!(private::read_json::<Value>(&path)?, malformed);
            fs::remove_file(path)?;
        }
        assert_eq!(agent.list().await?[0]["state"], "stopped");
        fs::remove_file(state.join("catalog-id"))?;
        assert!(agent.list().await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn a_service_exit_ends_the_observed_wait_and_points_to_its_log() -> Result<()> {
        let (_home, agent, id) = registered()?;
        let root = catalog::runtime(&agent.account, id);
        let lock = Lock::acquire(&root.join("owner.lock"))?;
        let run = Uuid::new_v4();
        let db = Catalog::open(&agent.account, true)?;
        db.intent(id, run)?;
        let mut item = db.get(id)?;
        let mut report = json!(Report::starting(run, &lock)?);
        report["phase"] = json!("degraded");
        report["processes"] = json!({"services": [
            {"name":"worker","status":"exited","exit_code":7,"restartable":true},
            {"name":"web","status":"running","pid":42,"restartable":false}
        ]});
        private::write_json(&root.join("owner.json"), &report)?;
        let logs = format!("parcela -w {id} logs worker");
        let reason = "worker exited with code 7";
        let status = agent.view(&item).await?;
        assert_eq!(status["state"], "unavailable");
        assert_eq!(status["reason"], reason);
        let next = status["next"].as_str().unwrap();
        assert!(next.starts_with(&logs) && next.contains("parcela ui"));
        let error = timeout(Duration::from_secs(2), agent.wait(id, run))
            .await?
            .unwrap_err();
        assert_eq!(error.to_string(), format!("{reason}. {next}"));
        let changed = agent.wait(id, Uuid::new_v4()).await.unwrap_err();
        assert_eq!(changed.to_string(), "run_changed");

        // The same exit remains useful when the last worker has stopped.
        // A deliberate stop, however, must not turn into an app failure.
        item.lease = None;
        for (phase, failure) in [(Phase::Failed, Some(reason)), (Phase::Stopped, None)] {
            report["phase"] = json!(phase);
            report["error"] = json!(failure);
            let evidence = Evidence {
                run: Some(run),
                launch: None,
                report: Some(serde_json::from_value(report.clone())?),
                stopping: false,
                previous_stop: None,
            };
            let status = agent.describe(&item, evidence, false, "verified")?;
            assert_eq!(status.row["reason"], json!(failure));
            assert_eq!(status.service_failed, failure.is_some());
            if failure.is_some() {
                assert_eq!(status.row["next"], logs);
            } else {
                assert_eq!(status.row["next"], format!("parcela -w {id} up"));
            }
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_restart_masks_only_the_replaced_service() -> Result<()> {
        let (_home, agent, id) = registered()?;
        let root = catalog::runtime(&agent.account, id);
        let lock = Lock::acquire(&root.join("owner.lock"))?;
        let run = Uuid::new_v4();
        let mut item = Catalog::open(&agent.account, false)?.get(id)?;
        item.lease = Some(run);
        let mut report = json!(Report::starting(run, &lock)?);
        report["phase"] = json!("degraded");
        report["replacing"] = json!("worker");
        report["processes"] = json!({"services": [
            {"name":"worker","status":"exited","exit_code":7,"restartable":true},
            {"name":"web","status":"running","pid":42,"restartable":true}
        ]});
        let describe = |report: &Value| -> Result<Status> {
            let evidence = Evidence {
                run: Some(run),
                launch: None,
                report: Some(serde_json::from_value(report.clone())?),
                stopping: false,
                previous_stop: None,
            };
            agent.describe(&item, evidence, true, "verified")
        };
        let mut unavailable = None;
        let replacing = describe(&report)?;
        assert_eq!(replacing.row["reason"], "service_restarting");
        let worker = &replacing.row["services"][0];
        assert_eq!(worker["status"], "restarting");
        assert!(worker.get("exit_code").is_none());
        assert!(replacing.ready(run, 0, &mut unavailable)?.is_none());
        report["processes"]["services"][1] = json!({
            "name":"web","status":"exited","exit_issue":"status_unavailable","restartable":true
        });
        let sibling = describe(&report)?;
        assert_eq!(
            sibling.row["reason"],
            "web exited without a recorded status"
        );
        assert_eq!(sibling.row["next"], format!("parcela -w {id} logs web"));
        assert!(sibling.ready(run, 0, &mut unavailable).is_err());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn transient_route_errors_keep_their_grace_period() -> Result<()> {
        let id = Uuid::new_v4();
        let run = Uuid::new_v4();
        let mut unavailable = None;
        let disconnected = || Status {
            row: json!({"workspace":id,"run":run,"state":"unavailable","reason":"edge_unavailable"}),
            service_failed: false,
            oldest_proof: 0,
        };
        assert!(disconnected().ready(run, 0, &mut unavailable)?.is_none());
        tokio::time::advance(Duration::from_secs(11)).await;
        assert!(disconnected().ready(run, 0, &mut unavailable)?.is_none());
        tokio::time::advance(Duration::from_secs(1)).await;
        let error = disconnected().ready(run, 0, &mut unavailable).unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("parcela -w {id} status"))
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn stop_waits_for_a_handoff_but_never_steals_a_lock() -> Result<()> {
        let root = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let path = root.path().canonicalize()?.join("operation.lock");
        let recovering = Lock::acquire(&path)?;
        let stop = stop_lock(&path);
        tokio::pin!(stop);
        assert!(
            timeout(Duration::from_millis(100), &mut stop)
                .await
                .is_err()
        );
        drop(recovering);
        let acquired = stop.await?;
        assert!(Lock::try_acquire(&path)?.is_none());
        let busy = stop_lock(&path).await.err().context("stole the lock")?;
        assert!(busy.to_string().contains("operation_busy"));
        drop(acquired);
        assert!(Lock::try_acquire(&path)?.is_some());
        Ok(())
    }
}
