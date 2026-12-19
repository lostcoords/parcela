//! A single writer owns public credential records and their activation state.
//! Only the protected machine channel can attest a peer-to-enrollment binding.
//! Neither the edge nor the browser receives the verifier's public key.
use super::*;
use files::Files;
use rustix::process::getuid;
use std::{io, path::Path};

mod files;
#[cfg(test)]
mod tests;

/// Exactly the fields needed for dispatch and cross-enrollment uniqueness.
/// This is a trusted account/edge protocol object, never browser input.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    scope: Scope,
    node: String,
    user: u64,
    digest: [u8; 32],
}

impl Binding {
    /// Reconstruct a protected dispatch row supplied by the trusted edge.
    pub fn new(scope: Scope, node: &str, user: u64, digest: [u8; 32]) -> Result<Self> {
        scope.check()?;
        require(identifier(node) && user != 0)?;
        Ok(Self {
            scope,
            node: node.into(),
            user,
            digest,
        })
    }

    fn of(record: &Record) -> Self {
        Self {
            scope: record.scope.clone(),
            user: record.user,
            node: record.node.clone(),
            digest: record.credential_digest(),
        }
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    pub fn node(&self) -> &str {
        &self.node
    }
    pub fn user(&self) -> u64 {
        self.user
    }
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    fn replaces(&self, old: &Self) -> bool {
        self.scope == old.scope
            && self.node == old.node
            && self.user == old.user
            && self.digest != old.digest
    }
}

/// For explicit reconciliation. An interrupted replacement may still have
/// either the old or the new dispatch binding. Neither may sign in.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub binding: Binding,
    pub active: bool,
    pub replacing: Option<Binding>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    record: Record,
    active: bool,
    replacing: Option<Binding>,
}

impl Entry {
    fn status(&self) -> Status {
        Status {
            binding: Binding::of(&self.record),
            active: self.active,
            replacing: self.replacing.clone(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    owner: u32,
    scope: Scope,
    entries: Vec<Entry>,
}

impl Snapshot {
    fn check(&self, scope: &Scope) -> Result<()> {
        require(
            self.version == 1
                && self.owner == getuid().as_raw()
                && self.scope == *scope
                && self.entries.len() <= LIMIT,
        )?;
        // Validate staged records too. A second registration may never take
        // over a reserved peer, handle or credential ID.
        scope.check()?;
        let mut digests = std::collections::HashSet::new();
        for (index, entry) in self.entries.iter().enumerate() {
            entry
                .record
                .check(scope, self.entries[..index].iter().map(|item| &item.record))?;
            let binding = Binding::of(&entry.record);
            require(digests.insert(binding.digest))?;
            if let Some(old) = &entry.replacing {
                require(!entry.active && binding.replaces(old) && digests.insert(old.digest))?;
            }
        }
        Ok(())
    }

    fn index(&self, binding: &Binding) -> Result<usize> {
        self.entries
            .iter()
            .position(|e| Binding::of(&e.record) == *binding)
            .ok_or(Denied)
    }

    fn bytes(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|_| Denied)
    }
}

impl From<io::Error> for Denied {
    fn from(_: io::Error) -> Self {
        Denied
    }
}

/// The caller supplies the provisioned, private account state directory.
/// Initialization and reopening are deliberately separate operations.
pub struct Store {
    files: Files,
    state: Snapshot,
}

enum Write<'a> {
    Register(Option<&'a Binding>),
    Update,
}

impl Store {
    pub fn initialize(path: &Path, scope: Scope) -> Result<Self> {
        scope.check()?;
        let state = Snapshot {
            version: 1,
            owner: getuid().as_raw(),
            scope,
            entries: Vec::new(),
        };
        let files = Files::initialize(path, &state.bytes()?)?;
        Ok(Self { files, state })
    }

    pub fn open(path: &Path, scope: Scope) -> Result<Self> {
        let (files, bytes) = Files::open(path)?;
        let state: Snapshot = serde_json::from_slice(&bytes).map_err(|_| Denied)?;
        state.check(&scope)?;
        Ok(Self { files, state })
    }

    pub fn inventory(&self) -> Vec<Status> {
        self.state.entries.iter().map(Entry::status).collect()
    }

    /// Supply the complete protected dispatch inventory for this enrollment.
    /// Unmatched active entries, extra bindings and duplicate peers fail the
    /// restore. A staged entry stays closed even with an exact edge match.
    pub fn connect(self, edge: &[Binding]) -> Result<Account> {
        self.files.verify()?;
        let mut seen = std::collections::HashSet::new();
        let inventory = self.inventory();
        for binding in edge {
            require(
                seen.insert(binding.node())
                    && inventory.iter().any(|item| {
                        item.binding == *binding || item.replacing.as_ref() == Some(binding)
                    }),
            )?;
        }
        let mut records = Vec::new();
        for entry in &self.state.entries {
            if entry.active {
                require(edge.contains(&Binding::of(&entry.record)))?;
                records.push(entry.record.clone());
            }
        }
        let agent = Agent::new(self.state.scope.clone(), records)?;
        Ok(Account { store: self, agent })
    }

    fn save(&mut self, next: Snapshot) -> Result<()> {
        next.check(&self.state.scope)?;
        self.files.replace(&next.bytes()?)?;
        self.state = next;
        Ok(())
    }

    fn stage(&mut self, record: &Record, write: Write<'_>) -> Result<Binding> {
        let binding = Binding::of(record);
        let mut next = self.state.clone();
        let replacing = match write {
            Write::Register(None) => None,
            Write::Register(Some(old)) => {
                let old_entry = next.entries.remove(next.index(old)?);
                require(
                    !old_entry.active && old_entry.replacing.is_none() && binding.replaces(old),
                )?;
                Some(old.clone())
            }
            Write::Update => {
                let old_entry = next.entries.remove(next.index(&binding)?);
                require(old_entry.active && old_entry.record.handle == record.handle)?;
                None
            }
        };
        next.entries.push(Entry {
            record: record.clone(),
            active: false,
            replacing,
        });
        self.save(next)?;
        Ok(binding)
    }

    // There is no public "activate pending" operation. This can run only
    // after a fresh, successful ceremony and a matching edge acknowledgement.
    fn activate(&mut self, accepted: &Binding, approved: impl FnOnce() -> bool) -> Result<()> {
        let mut next = self.state.clone();
        let index = next.index(accepted)?;
        require(!next.entries[index].active)?;
        next.entries[index].active = true;
        next.entries[index].replacing = None;
        next.check(&self.state.scope)?;
        self.files.activate(&next.bytes()?, approved)?;
        self.state = next;
        Ok(())
    }
}

/// One serialized account owner holds both the writer lease and verifier.
pub struct Account {
    store: Store,
    agent: Agent,
}

impl Account {
    pub fn agent(&mut self) -> &mut Agent {
        &mut self.agent
    }

    pub fn inventory(&self) -> Vec<Status> {
        self.store.inventory()
    }

    /// The edge must atomically compare expected (None means unoccupied),
    /// enforce uniqueness, check the guard at commit and echo the new binding.
    pub fn confirm(
        &mut self,
        window: Window,
        code: &str,
        expected: Option<&Binding>,
        current: impl Fn() -> Option<Peer>,
        bind: impl FnOnce(Option<&Binding>, &Binding, &mut CommitGuard<'_>) -> Result<Binding>,
    ) -> Result<Binding> {
        let (record, approval) = self
            .agent
            .confirm(window, code, &current, |record, guard| {
                let next = self.store.stage(record, Write::Register(expected))?;
                require(bind(expected, &next, guard)? == next)
            })?;
        let binding = Binding::of(&record);
        self.store.activate(&binding, || {
            approval.verify(&self.agent.edge, &current).is_ok()
        })?;
        self.agent.install(record);
        Ok(binding)
    }

    /// Keep the updated counter unavailable until the edge confirms the
    /// exact binding and the verifier rechecks authority and the deadline.
    pub fn finish_login(
        &mut self,
        peer: &Peer,
        cookie: &[u8],
        body: &[u8],
        current: impl Fn() -> Option<Peer>,
        verify: impl FnOnce(&Binding, &mut CommitGuard<'_>) -> Result<Binding>,
    ) -> Result<Session> {
        let (session, approval) =
            self.agent
                .finish_login(peer, cookie, body, &current, |record, guard| {
                    let binding = self.store.stage(record, Write::Update)?;
                    require(verify(&binding, guard)? == binding)
                })?;
        let device = self.agent.devices.get(peer.node()).ok_or(Denied)?;
        let binding = Binding::of(&device.record);
        if self
            .store
            .activate(&binding, || {
                approval.verify(&self.agent.edge, &current).is_ok()
            })
            .is_err()
        {
            self.agent.devices.remove(peer.node());
            return Err(Denied);
        }
        Ok(session)
    }

    /// Close admission immediately and durably before a revoke or explicitly
    /// authorized replacement. Already closed records remain closed.
    pub fn suspend(&mut self, binding: &Binding) -> Result<()> {
        let mut next = self.store.state.clone();
        let index = next.index(binding)?;
        if next.entries[index].active {
            self.agent.revoke(binding.node(), binding.digest);
            next.entries[index].active = false;
            self.store.save(next)?;
        }
        Ok(())
    }

    /// The caller closes streams and confirms that the machine has removed
    /// both possible bindings. Failure leaves the record durably suspended.
    pub fn delete(
        &mut self,
        binding: &Binding,
        detach: impl FnOnce(&Status) -> Result<()>,
    ) -> Result<()> {
        self.suspend(binding)?;
        let mut next = self.store.state.clone();
        let entry = next.entries.remove(next.index(binding)?);
        detach(&entry.status())?;
        self.store.save(next)
    }
}
