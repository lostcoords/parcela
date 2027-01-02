//! Loaded names outlive the publishing agent. A stopped URL still has its own
//! certificate and can return a generic 503 without starting any application.
mod drains;
mod sharing;
use super::{
    protocol::Open,
    store::{Name, Store, valid_assignment},
};
use crate::{
    ingress::{
        Access, Backend, Channel, Claim, LocalRequest, Opening, Registry,
        issuer::{Certificates, Client, Slot},
    },
    machine::{
        ipc,
        policy::{Account, Machine},
    },
};
use anyhow::{Context, Result, ensure};
use rustls::crypto::CryptoProvider;
pub(super) use sharing::{Invitation, Share};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval},
};
use uuid::Uuid;

#[derive(Clone)]
pub struct Entry {
    pub claim: Claim,
    pub slot: Slot,
    owner: Uuid,
}

#[derive(Default)]
struct Names {
    entries: HashMap<Uuid, Entry>,
    order: VecDeque<Uuid>,
    urgent: HashSet<Uuid>,
    refresh: HashSet<Uuid>,
}

pub struct Directory {
    names: Mutex<Names>,
    short: Mutex<HashMap<Uuid, Entry>>,
    registry: Registry,
    tls: Arc<Certificates>,
    provider: Arc<CryptoProvider>,
    issuer: Client,
    pub(super) drains: Arc<drains::Drains>,
    network: sharing::Network,
}

impl Directory {
    pub fn new(
        registry: Registry,
        tls: Arc<Certificates>,
        provider: Arc<CryptoProvider>,
        issuer: Client,
    ) -> Self {
        Self {
            names: Mutex::default(),
            short: Mutex::default(),
            registry,
            tls,
            provider,
            issuer,
            drains: Arc::default(),
            network: sharing::Network::default(),
        }
    }

    pub fn load(&self, owner: &Account, name: &Name, priority: bool) -> Result<Entry> {
        let mut names = self.names.lock().expect("names");
        if priority {
            names.urgent.insert(name.binding);
        }
        if let Some(entry) = names.entries.get(&name.binding) {
            ensure!(entry.owner == owner.id, "wrong_owner");
            return Ok(entry.clone());
        }
        let purpose = if valid_assignment(owner.id, name.binding, &name.hostname, true) {
            Access::Dashboard
        } else {
            ensure!(
                valid_assignment(owner.id, name.binding, &name.hostname, false),
                "invalid application origin"
            );
            Access::Local
        };
        let slot = self.tls.reserve(&name.hostname, name.binding)?;
        let claim = match self.registry.reserve_for(
            &name.hostname,
            owner.id,
            name.binding,
            owner.streams,
            Some(purpose),
        ) {
            Ok(claim) => claim,
            Err(e) => {
                self.tls.remove(&slot);
                return Err(e);
            }
        };
        let entry = Entry {
            claim,
            slot,
            owner: owner.id,
        };
        names.entries.insert(name.binding, entry.clone());
        names.order.push_back(name.binding);
        Ok(entry)
    }

    /// Match the short names to the live reservations. The query runs under the
    /// lock, so an older answer can't replace a newer one. A name that can't be
    /// reserved stays absent and its full address keeps working.
    pub fn shorten(&self, store: &Store, machine: &Machine) -> Result<()> {
        let mut short = self.short.lock().expect("short names");
        let wanted = store.short_names()?;
        short.retain(|id, entry| {
            let keep = wanted.contains_key(id) && self.get(entry.owner, *id).is_ok();
            if !keep {
                self.registry.forget_durable(&entry.claim);
                self.tls.remove(&entry.slot);
            }
            keep
        });
        for (id, host) in wanted {
            let full = self.names.lock().expect("names").entries.get(&id).cloned();
            let Some((full, owner)) = full.and_then(|full| {
                let owner = machine.accounts.iter().find(|a| a.id == full.owner)?;
                Some((full, owner))
            }) else {
                continue;
            };
            if short.contains_key(&id) {
                continue;
            }
            let Ok(slot) = self.tls.reserve(&host, id) else {
                continue;
            };
            match self.registry.short(&host, &full.claim, owner.streams) {
                Ok(claim) => {
                    short.insert(
                        id,
                        Entry {
                            claim,
                            slot,
                            owner: owner.id,
                        },
                    );
                }
                Err(_) => {
                    self.tls.remove(&slot);
                }
            }
        }
        Ok(())
    }

    pub fn remove(&self, id: Uuid) {
        let mut names = self.names.lock().expect("names");
        if let Some(entry) = names.entries.remove(&id) {
            self.registry.forget_durable(&entry.claim);
            self.tls.remove(&entry.slot);
        }
        names.urgent.remove(&id);
        names.refresh.remove(&id);
    }

    pub fn refresh(&self) {
        let mut names = self.names.lock().expect("names");
        names.refresh = names.entries.keys().copied().collect();
    }

    pub fn resize(&self, owner: Uuid, streams: usize) {
        self.registry.quota(owner, streams)
    }

    pub(super) fn streams_in_use(&self, owner: Uuid) -> (usize, usize) {
        self.registry.streams_in_use(owner)
    }

    pub fn disable(&self, owner: Uuid) {
        let ids: Vec<_> = self
            .names
            .lock()
            .expect("names")
            .entries
            .iter()
            .filter_map(|(id, entry)| (entry.owner == owner).then_some(*id))
            .collect();
        for id in ids {
            self.remove(id);
        }
    }

    pub fn get(&self, owner: Uuid, id: Uuid) -> Result<Entry> {
        self.names
            .lock()
            .expect("names")
            .entries
            .get(&id)
            .filter(|e| e.owner == owner)
            .cloned()
            .context("binding_changed")
    }

    /// Sign outside the directory lock. Service active names before bookmarked
    /// ones. Limit the global rate and per-owner concurrency at the source.
    pub async fn maintain(self: Arc<Self>, shortcut: Slot) -> Result<()> {
        let mut tick = interval(Duration::from_millis(125));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        // A full and a short name share their binding. Track them separately.
        let mut retries = HashMap::<(Uuid, bool), Instant>::new();
        let mut inflight = HashMap::<(Uuid, bool), Uuid>::new();
        let mut tasks = JoinSet::new();
        loop {
            tick.tick().await;
            while let Some(outcome) = tasks.try_join_next() {
                let (id, success): ((Uuid, bool), bool) = outcome?;
                inflight.remove(&id);
                if !success {
                    retries.insert(id, Instant::now() + Duration::from_secs(3));
                } else if let (id, false) = id {
                    let mut names = self.names.lock().expect("names");
                    names.urgent.remove(&id);
                    names.refresh.remove(&id);
                }
            }
            let now = Instant::now();
            retries.retain(|_, until| *until > now);
            let mut next = Vec::new();
            {
                let mut names = self.names.lock().expect("names");
                let queued: Vec<_> = names.urgent.iter().copied().collect();
                for id in queued {
                    if !names.entries.get(&id).is_some_and(|e| e.slot.renewal_due()) {
                        names.urgent.remove(&id);
                    }
                }
                // Round-robin across owners even after a flood of cold names.
                let mut select = |slot: &Slot, owner: Uuid, short: bool, force: bool| {
                    let id = (slot.binding(), short);
                    if next.len() >= 3
                        || inflight.len() >= 12
                        || inflight.contains_key(&id)
                        || retries.contains_key(&id)
                        || inflight.values().filter(|o| **o == owner).count() >= 2
                        || (!force && !slot.renewal_due())
                    {
                        return;
                    }
                    inflight.insert(id, owner);
                    next.push((slot.clone(), short));
                };
                select(&shortcut, Uuid::nil(), false, false);
                for id in &names.urgent {
                    if let Some(entry) = names.entries.get(id) {
                        select(&entry.slot, entry.owner, false, names.refresh.contains(id));
                    }
                }
                for _ in 0..names.order.len().min(256) {
                    let Some(id) = names.order.pop_front() else {
                        break;
                    };
                    if let Some(entry) = names.entries.get(&id) {
                        select(&entry.slot, entry.owner, false, names.refresh.contains(&id));
                        names.order.push_back(id);
                    }
                }
                drop(names);
                for entry in self.short.lock().expect("short names").values() {
                    select(&entry.slot, entry.owner, true, false);
                }
            }
            for (slot, short) in next {
                let task = self.clone();
                tasks.spawn(async move {
                    let success = slot.renew(&task.issuer, &task.provider).await.is_ok();
                    ((slot.binding(), short), success)
                });
            }
        }
    }
}

pub struct PrivateStream {
    data: ipc::Data,
    slot: Slot,
}

impl PrivateStream {
    pub fn new(account: &Account, peer: ipc::Peer, proof: Uuid, open: Open, slot: Slot) -> Self {
        Self {
            data: ipc::Data {
                socket: account.runtime().join("data.sock"),
                peer,
                proof,
                open,
            },
            slot,
        }
    }

    fn connect(&self, local: Option<LocalRequest>, control: Option<Channel>) -> Opening<'_> {
        Box::pin(async move {
            let socket = self.data.connect(local, control).await?;
            if !self.available() {
                return Err(io::Error::other("binding_changed"));
            }
            Ok(socket)
        })
    }
}

impl Backend for PrivateStream {
    fn available(&self) -> bool {
        self.slot.current().is_some()
    }
    fn open(&self) -> Opening<'_> {
        self.connect(None, None)
    }
    fn local(&self, request: LocalRequest, control: Option<Channel>) -> Option<Opening<'_>> {
        Some(self.connect(Some(request), control))
    }
}
