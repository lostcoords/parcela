//! An approval names exactly one operation in one reviewed workspace state.
//! The browser receives a short-lived opaque ID. It cannot change an argument
//! at confirmation time. A later state transition fences every previous tab.
use super::{Agent, ipc, policy};
use crate::machine::{
    account::{
        catalog::{self, Catalog, Checkout, Item, Launch},
        inputs::Inputs,
    },
    data::{self, Resolution, SnapshotOrigin},
    policy::Account,
};
use crate::project::config::Manifest;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

const MAX_AGE: u64 = 120_000;

#[derive(Deserialize)]
#[serde(
    deny_unknown_fields,
    tag = "action",
    content = "params",
    rename_all = "snake_case"
)]
pub(super) enum Intent {
    Up {
        digest: String,
    },
    Down {
        run: Uuid,
    },
    Restart {
        run: Uuid,
        service: String,
    },
    Retire {
        digest: String,
    },
    Snapshot {
        digest: String,
        name: String,
    },
    Restore {
        digest: String,
        name: String,
    },
    Fresh {
        digest: String,
        retained: Vec<Uuid>,
    },
    Setup {
        digest: String,
        generation: i64,
        decision: Resolution,
    },
}

impl Intent {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Up { .. } => "up",
            Self::Down { .. } => "down",
            Self::Restart { .. } => "restart",
            Self::Retire { .. } => "retire",
            Self::Snapshot { .. } => "snapshot",
            Self::Restore { .. } => "restore",
            Self::Fresh { .. } => "fresh",
            Self::Setup { .. } => "setup",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    revision: i64,
    command: Intent,
}

pub(super) struct Pending {
    pub session: String,
    pub stamp: Stamp,
    pub command: Intent,
    pub origin: Option<SnapshotOrigin>,
}

pub(in crate::machine::account) struct Stamp {
    issued: u64,
    enrollment: Uuid,
    item: Item,
    launch_hash: Option<String>,
    pub(in crate::machine::account) inputs: Option<String>,
}

fn launch(account: &Account, item: &Item) -> Result<Launch> {
    let record = Launch::read(account, item)?.context("missing recorded run")?;
    ensure!(Some(record.allocation.run) == item.lease, "run_changed");
    Ok(record)
}

pub(super) fn retirement_digest(checkout: &Checkout) -> Result<String> {
    Ok(policy::digest(&serde_json::to_vec(checkout)?))
}

impl Stamp {
    pub(super) fn fresh(&self, now: u64) -> bool {
        now >= self.issued && now - self.issued < MAX_AGE
    }
    pub(super) fn workspace(&self) -> Uuid {
        self.item.checkout.id
    }

    /// Called under the workspace operation lock. Invalidating prior
    /// confirmations before executing also covers a partial/failed action.
    pub(in crate::machine::account) fn begin(self, account: &Account, item: &Item) -> Result<()> {
        ensure!(
            self.fresh(ipc::stamp()?)
                && self.enrollment == account.id
                && item.checkout == self.item.checkout
                && item.lease == self.item.lease
                && item.revision == self.item.revision,
            "workspace_changed: review this operation again"
        );
        if let Some(hash) = self.launch_hash {
            ensure!(
                policy::digest(launch(account, item)?.document.as_bytes()) == hash,
                "run_changed"
            );
        }
        Catalog::open(account, true)?.advance(item.checkout.id, item.revision)
    }
}

impl Agent {
    pub(super) fn prepare(&self, id: Uuid, session: String, bytes: &[u8]) -> Result<Value> {
        let Prepare { revision, command } = serde_json::from_slice(bytes)?;
        let item = Catalog::open(&self.account, false)?.get(id)?;
        ensure!(
            item.revision == revision,
            "workspace_changed: refresh and review again"
        );
        let mut origin = None;
        let mut commands = Vec::new();
        let mut launch_hash = None;
        match &command {
            Intent::Down { run } | Intent::Restart { run, .. } => {
                ensure!(item.lease == Some(*run), "run_changed");
                let record = launch(&self.account, &item)?;
                let manifest = Manifest::parse(&record.document)?;
                launch_hash = Some(policy::digest(record.document.as_bytes()));
                if let Intent::Restart { service, .. } = &command {
                    item.checkout.confirmed(launch_hash.as_deref())?;
                    let process = manifest.processes.get(service).context("unknown service")?;
                    commands.push(json!({"name":service,"command":process.command}));
                } else {
                    for (name, p) in manifest.processes {
                        if let Some(stop) = p.stop {
                            commands.push(json!({"name":name,"command":stop}));
                        }
                    }
                }
            }
            Intent::Retire { digest } => {
                ensure!(
                    item.lease.is_none() && retirement_digest(&item.checkout)? == *digest,
                    "registration_changed"
                );
            }
            Intent::Up { digest }
            | Intent::Snapshot { digest, .. }
            | Intent::Restore { digest, .. }
            | Intent::Fresh { digest, .. }
            | Intent::Setup { digest, .. } => {
                ensure!(item.lease.is_none(), "stop the workspace first");
                let (_, manifest) = item.checkout.confirmed(Some(digest))?;
                if let Intent::Restore { name, .. } = &command {
                    origin = Some(data::review_source(
                        &self.account,
                        &item.checkout.resource(),
                        &manifest,
                        name,
                    )?);
                }
            }
        }
        let source = json!(origin);
        let mut inputs = None;
        let mut environment = Value::Null;
        if matches!(&command, Intent::Up { .. } | Intent::Restart { .. }) {
            let approved = Inputs::load(&catalog::runtime(&self.account, id))?;
            if matches!(&command, Intent::Restart { .. }) {
                approved.check(&launch(&self.account, &item)?.inputs)?;
            }
            environment = approved.review();
            inputs = approved.fingerprint;
        }
        let stamp = Stamp {
            issued: ipc::stamp()?,
            enrollment: self.account.id,
            item,
            launch_hash,
            inputs,
        };
        let approval = self.browser.offer(Pending {
            session,
            stamp,
            command,
            origin,
        })?;
        Ok(
            json!({"approval":approval,"expires_in":MAX_AGE/1000,"commands":commands,"source":source,"environment":environment}),
        )
    }
}
