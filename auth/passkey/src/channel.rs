//! A transport incarnation is local to one adapter process. Fence every
//! ceremony with the authenticated agent-to-edge session as well.
use super::*;
use std::sync::Weak;

/// Keep this token in the authenticated channel task. Losing that task denies
/// admission immediately, even if a storage callback holds the agent lock.
#[must_use]
pub struct Channel(Arc<Uuid>);

impl Channel {
    pub fn epoch(&self) -> Uuid {
        *self.0
    }
}

// Never upgrade this weak reference. Only the channel owner may keep the
// connection alive, even during concurrent checks on long-lived streams.
#[derive(Default)]
pub(super) struct Edge {
    epoch: Uuid,
    token: Weak<Uuid>,
}

impl Edge {
    pub(super) fn live(&self) -> bool {
        self.token.strong_count() != 0
    }

    fn admits(&self, peer: &Peer) -> bool {
        self.epoch == peer.epoch && self.live()
    }
}

impl Agent {
    /// Use a fresh, authenticated session UUID on every connection. A new
    /// connection cancels all pending work, including open terminal windows.
    pub fn attach(&mut self, epoch: Uuid) -> Result<Channel> {
        self.clear_channel();
        require(!epoch.is_nil() && self.edge.epoch != epoch)?;
        let channel = Channel(Arc::new(epoch));
        self.edge = Edge {
            epoch,
            token: Arc::downgrade(&channel.0),
        };
        Ok(channel)
    }

    /// Discard all volatile channel state. Ignore delayed notifications
    /// from an earlier channel. Stable device credentials remain installed.
    pub fn disconnect_edge(&mut self, epoch: Uuid) {
        if self.edge.epoch == epoch {
            self.clear_channel();
        }
    }

    fn clear_channel(&mut self) {
        self.edge.token = Weak::new();
        self.pairing = None;
        for d in self.devices.values_mut() {
            d.challenge = None;
            d.active = None;
        }
    }

    pub(super) fn connected(&self, peer: &Peer) -> bool {
        self.scope.tailnet == peer.tailnet && self.edge.admits(peer)
    }
}

// Retained only through the final account activation. The storage layer
// checks the same live authority after the last potentially slow data sync.
pub(super) struct Approval {
    peer: Peer,
    deadline: Duration,
}

impl Approval {
    pub(super) fn verify(&self, edge: &Edge, current: &dyn Fn() -> Option<Peer>) -> Result<()> {
        // The lookup can itself block. Read the clock and channel afterward.
        let fresh = current().ok_or(Denied)?;
        require(fresh == self.peer && edge.admits(&fresh) && now() < self.deadline)
    }
}

/// Guard an account credential write. Stage changes privately, call check()
/// while holding the storage transaction at its commit point, and keep the
/// binding unavailable until the agent also confirms success. An uncertain
/// outcome must remain closed and be reconciled before restoration.
pub struct CommitGuard<'a> {
    edge: &'a Edge,
    approval: Approval,
    current: &'a dyn Fn() -> Option<Peer>,
    checked: bool,
}

impl<'a> CommitGuard<'a> {
    fn verify(&self) -> Result<()> {
        self.approval.verify(self.edge, self.current)
    }

    pub fn check(&mut self) -> Result<()> {
        self.checked = false;
        self.verify()?;
        self.checked = true;
        Ok(())
    }

    pub(super) fn run(
        edge: &'a Edge,
        expected: &'a Peer,
        deadline: Duration,
        current: &'a dyn Fn() -> Option<Peer>,
        stage: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<Approval> {
        let mut guard = Self {
            edge,
            approval: Approval {
                peer: expected.clone(),
                deadline,
            },
            current,
            checked: false,
        };
        guard.verify()?;
        stage(&mut guard)?;
        require(guard.checked)?;
        guard.verify()?;
        Ok(guard.approval)
    }
}
