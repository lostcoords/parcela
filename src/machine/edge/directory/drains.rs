//! Keep stream completion independent of the agent connection. Dropping a
//! lease already closes admission. Waiting for a process to be safe to
//! replace must never delay other accounts or the next lease renewal.
use crate::ingress::Drain;
use anyhow::{Result, ensure};
use std::{
    collections::{BTreeSet, HashMap},
    sync::Mutex,
};
use uuid::Uuid;

struct Stream {
    run: Uuid,
    share: Option<Uuid>,
    receipt: Drain,
}

#[derive(Default)]
pub(in crate::machine::edge) struct Drains(Mutex<HashMap<Uuid, Vec<Stream>>>);

impl Drains {
    pub(in crate::machine::edge) fn track(
        &self,
        owner: Uuid,
        run: Uuid,
        share: Option<Uuid>,
        receipt: Drain,
    ) {
        self.0
            .lock()
            .expect("drains")
            .entry(owner)
            .or_default()
            .push(Stream {
                run,
                share,
                receipt,
            });
    }

    fn visit(&self, owner: Uuid, mut closing: impl FnMut(&Stream)) {
        let mut all = self.0.lock().expect("drains");
        if let Some(entries) = all.get_mut(&owner) {
            entries.retain(|entry| {
                if !entry.receipt.closed() {
                    return true;
                }
                // Admission has closed before we read the count. No new
                // stream can race an observed zero, even on reconnect.
                if entry.receipt.empty() {
                    return false;
                }
                closing(entry);
                true
            });
            if entries.is_empty() {
                all.remove(&owner);
            }
        }
    }

    pub(in crate::machine::edge) fn pending(&self, owner: Uuid) -> BTreeSet<Uuid> {
        let mut runs = BTreeSet::new();
        self.visit(owner, |s| {
            runs.insert(s.run);
        });
        runs
    }

    pub(in crate::machine::edge) fn require_idle(
        &self,
        owner: Uuid,
        run: Uuid,
        share: Option<Uuid>,
    ) -> Result<()> {
        let mut busy = false;
        self.visit(owner, |s| {
            busy |= s.run == run && (share.is_none() || s.share == share);
        });
        ensure!(!busy, "drain_pending");
        Ok(())
    }
}
