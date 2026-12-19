//! Loaded names outlive the publishing agent. A stopped URL still has its own
//! certificate and can return a generic 503 without starting any application.
mod drains;
mod sharing;
use super::{
    protocol::Open,
    store::{Name, valid_assignment},
};
use crate::{
    ingress::{
        Access, Backend, Channel, Claim, Opening, Registry,
        issuer::{Certificates, Client, Slot},
    },
    machine::{ipc, policy::Account},
};
use anyhow::{Context, Result, ensure};
use rustls::crypto::CryptoProvider;
pub(super) use sharing::{Invitation, Share};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval, timeout},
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
    pub async fn maintain(self: Arc<Self>) -> Result<()> {
        let mut tick = interval(Duration::from_millis(125));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut retries = HashMap::<Uuid, Instant>::new();
        let mut inflight = HashMap::<Uuid, Uuid>::new();
        let mut tasks = JoinSet::new();
        loop {
            tick.tick().await;
            while let Some(outcome) = tasks.try_join_next() {
                let (id, success): (Uuid, bool) = outcome?;
                inflight.remove(&id);
                if !success {
                    retries.insert(id, Instant::now() + Duration::from_secs(3));
                } else {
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
                let mut select = |id: Uuid, entry: &Entry, force: bool| {
                    if next.len() >= 3
                        || inflight.len() >= 12
                        || inflight.contains_key(&id)
                        || retries.contains_key(&id)
                        || inflight.values().filter(|o| **o == entry.owner).count() >= 2
                        || (!force && !entry.slot.renewal_due())
                    {
                        return;
                    }
                    inflight.insert(id, entry.owner);
                    next.push(entry.slot.clone());
                };
                for id in &names.urgent {
                    if let Some(entry) = names.entries.get(id) {
                        select(*id, entry, names.refresh.contains(id));
                    }
                }
                for _ in 0..names.order.len().min(256) {
                    let Some(id) = names.order.pop_front() else {
                        break;
                    };
                    if let Some(entry) = names.entries.get(&id) {
                        select(id, entry, names.refresh.contains(&id));
                        names.order.push_back(id);
                    }
                }
            }
            for slot in next {
                let task = self.clone();
                tasks.spawn(async move {
                    let success = slot.renew(&task.issuer, &task.provider).await.is_ok();
                    (slot.binding(), success)
                });
            }
        }
    }
}

pub struct PrivateStream {
    socket: PathBuf,
    peer: ipc::Peer,
    proof: Uuid,
    open: Open,
    slot: Slot,
}

impl PrivateStream {
    pub fn new(account: &Account, peer: ipc::Peer, proof: Uuid, open: Open, slot: Slot) -> Self {
        Self {
            socket: account.runtime().join("data.sock"),
            peer,
            proof,
            open,
            slot,
        }
    }

    async fn dial(&self) -> Result<Channel> {
        let mut socket = ipc::connect(&self.socket, self.peer.uid).await?;
        ensure!(ipc::peer(&socket)? == self.peer, "agent_replaced");
        ipc::send(&mut socket, &self.open).await?;
        let mut proof = [0; 16];
        socket.read_exact(&mut proof).await?;
        ensure!(
            proof == *self.proof.as_bytes() && self.available(),
            "binding_changed"
        );
        Ok(Box::new(socket))
    }
}

impl Backend for PrivateStream {
    fn available(&self) -> bool {
        self.slot.current().is_some()
    }
    fn open(&self) -> Opening<'_> {
        Box::pin(async move {
            timeout(Duration::from_secs(2), self.dial())
                .await
                .map_err(io::Error::other)?
                .map_err(io::Error::other)
        })
    }
}
