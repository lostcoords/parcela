//! The control path keeps only credential digests, deadlines and cancellation
//! handles. Stop and logout never wait for provider I/O or the VM broker.
use super::{Phase, page};
use crate::{
    ingress::{grant::preview::Ticket, tailnet::Reviewer},
    review::{
        authority::{Login, Offer, Revocation},
        boot_time,
    },
};
use anyhow::{Result, ensure};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

pub(super) struct Session {
    pub id: Uuid,
    pub peer: Reviewer,
    pub revoked: Revocation,
    expires: Duration,
    current: Mutex<Option<Arc<Run>>>,
}

impl Session {
    pub fn new(login: &Login, peer: Reviewer) -> Self {
        Self {
            id: login.session,
            peer,
            revoked: login.revocation.clone(),
            expires: login.expires_at,
            current: Mutex::new(None),
        }
    }
    pub fn active(&self) -> bool {
        self.peer.active()
            && !self.revoked.ended()
            && boot_time().is_ok_and(|now| now < self.expires)
    }
    pub fn active_run(&self) -> Option<Uuid> {
        self.current
            .lock()
            .expect("review session")
            .as_ref()
            .filter(|r| r.pending())
            .map(|r| r.id)
    }
    pub fn lookup(&self, id: Uuid) -> Option<Arc<Run>> {
        self.current
            .lock()
            .expect("review session")
            .as_ref()
            .filter(|r| r.id == id)
            .cloned()
    }
    pub fn offer(&self, offer: &Offer) -> Result<()> {
        let mut current = self.current.lock().expect("review session");
        ensure!(
            self.active() && current.as_ref().is_none_or(|r| !r.pending()),
            "review in use"
        );
        *current = Some(Arc::new(Run::new(offer.operation, offer.expires_at)));
        Ok(())
    }
    pub fn confirm(&self, id: Uuid) -> Option<Arc<Run>> {
        let current = self.current.lock().expect("review session");
        let run = current.as_ref().filter(|r| r.id == id)?;
        (self.active() && run.confirm()).then(|| run.clone())
    }
}

struct Status {
    phase: Phase,
    decision: Option<Revocation>,
    handoff: Option<(String, Ticket)>,
}

pub(super) struct Run {
    pub id: Uuid,
    until: Duration,
    pub stop: Revocation,
    state: Mutex<Status>,
}

impl Run {
    fn new(id: Uuid, until: Duration) -> Self {
        Self {
            id,
            until,
            stop: Revocation::new(),
            state: Mutex::new(Status {
                phase: Phase::Offered,
                decision: None,
                handoff: None,
            }),
        }
    }
    fn pending(&self) -> bool {
        matches!(
            self.state.lock().expect("review state").phase,
            Phase::Checking | Phase::Preparing | Phase::Booting | Phase::Running | Phase::Closing
        )
    }
    fn confirm(&self) -> bool {
        let mut guard = self.state.lock().expect("review state");
        if guard.phase != Phase::Offered || !boot_time().is_ok_and(|now| now < self.until) {
            return false;
        }
        guard.phase = Phase::Checking;
        true
    }
    pub fn bind(&self, decision: Revocation) -> Result<()> {
        let mut state = self.state.lock().expect("review state");
        if self.stop.ended() || state.phase != Phase::Checking || decision.ended() {
            decision.revoke();
            anyhow::bail!("review cancelled");
        }
        state.decision = Some(decision);
        state.phase = Phase::Preparing;
        Ok(())
    }
    pub fn started(&self) {
        let mut state = self.state.lock().expect("review state");
        if state.phase == Phase::Preparing {
            state.phase = Phase::Booting;
        }
    }
    pub fn ready(&self, name: String, ticket: Ticket) -> bool {
        let mut state = self.state.lock().expect("review state");
        if state.phase != Phase::Booting || state.decision.as_ref().is_none_or(Revocation::ended) {
            return false;
        }
        state.phase = Phase::Running;
        state.handoff = Some((name, ticket));
        true
    }
    pub fn cancel(&self) {
        let mut state = self.state.lock().expect("review state");
        self.stop.revoke();
        if let Some(decision) = state.decision.take() {
            decision.revoke();
        }
        state.handoff = None;
        state.phase = match state.phase {
            Phase::Offered => Phase::Stopped,
            Phase::Busy | Phase::Stopped | Phase::Failed => state.phase,
            _ => Phase::Closing,
        };
    }
    pub fn finish(&self, outcome: Phase) {
        self.cancel();
        self.state.lock().expect("review state").phase = outcome;
    }
    pub fn progress(&self) -> page::Reply {
        let mut state = self.state.lock().expect("review state");
        if state.phase == Phase::Running
            && state.decision.as_ref().is_some_and(|d| !d.ended())
            && let Some((name, ticket)) = state.handoff.take()
        {
            return page::handoff(&name, ticket);
        }
        page::progress(self.id, state.phase)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_one_confirmation_and_stop_never_misses_a_late_decision() {
        let run = Arc::new(Run::new(
            Uuid::new_v4(),
            boot_time().unwrap() + Duration::from_secs(5),
        ));
        let attempts: Vec<_> = (0..12)
            .map(|_| {
                let r = run.clone();
                std::thread::spawn(move || r.confirm())
            })
            .collect();
        assert_eq!(
            attempts
                .into_iter()
                .map(|t| t.join().unwrap())
                .filter(|v| *v)
                .count(),
            1
        );
        run.cancel();
        let late = Revocation::new();
        assert!(run.bind(late.clone()).is_err());
        assert!(late.ended());
        run.started();
        assert!(!run.confirm());
        assert!(run.pending());
        run.finish(Phase::Stopped);
        assert!(!run.pending());
        assert!(!Run::new(Uuid::new_v4(), Duration::ZERO).confirm());
    }
}
