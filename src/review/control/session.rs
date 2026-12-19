//! Session-local review and display state. Stop and logout never wait for
//! provider I/O or the VM broker.
use super::{Peer, Phase, Ticket, page};
use crate::review::{
    authority::{Login, Offer, Revocation},
    boot_time,
};
use anyhow::{Result, ensure};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

/// Display only. A refresh says nothing about the next provider request or
/// another browser, even when both browsers belong to the same reviewer.
#[derive(Clone, Copy)]
pub(super) enum Inbox {
    Unchecked,
    Refreshed,
    Failed,
}

pub(super) struct Session {
    pub id: Uuid,
    pub peer: Peer,
    pub revoked: Revocation,
    expires: Duration,
    inbox: Mutex<Inbox>,
    current: Mutex<Option<Arc<Run>>>,
    // Only competing inspections and confirmations use this guard. Stop
    // and logout never need it, even while provider I/O is stalled.
    pub inspection: Mutex<()>,
}

impl Session {
    pub fn new(login: &Login, peer: Peer) -> Self {
        Self {
            id: login.session,
            peer,
            revoked: login.revocation.clone(),
            expires: login.expires_at,
            inbox: Mutex::new(Inbox::Unchecked),
            current: Mutex::new(None),
            inspection: Mutex::new(()),
        }
    }
    pub fn inbox(&self) -> Inbox {
        *self.inbox.lock().expect("review inbox")
    }
    pub fn record_refresh(&self, result: Inbox) {
        *self.inbox.lock().expect("review inbox") = result;
    }
    pub fn active(&self) -> bool {
        self.peer.active()
            && !self.revoked.ended()
            && boot_time().is_ok_and(|now| now < self.expires)
    }
    pub fn active_run(&self) -> Option<Arc<Run>> {
        self.current
            .lock()
            .expect("review session")
            .as_ref()
            .filter(|r| r.pending())
            .cloned()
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
        *current = Some(Arc::new(Run::new(
            offer.operation,
            offer.expires_at,
            offer.details.pull,
            offer.details.head.clone(),
        )));
        Ok(())
    }
    pub fn confirm(&self, id: Uuid) -> Option<Arc<Run>> {
        let _inspect = self.inspection.try_lock().ok()?;
        let current = self.current.lock().expect("review session");
        let run = current.as_ref().filter(|r| r.id == id)?;
        (self.active() && run.confirm()).then(|| run.clone())
    }
}

struct Status {
    phase: Phase,
    decision: Option<Revocation>,
    handoff: Option<Handoff>,
}

// The ticket leaves once. The verified origin is safe to show again
// in this same review session and confers no access by itself.
struct Handoff {
    name: String,
    ticket: Option<Ticket>,
}

pub(super) struct Run {
    pub id: Uuid,
    pub pull: u64,
    pub head: String,
    until: Duration,
    pub stop: Revocation,
    state: Mutex<Status>,
}

impl Run {
    fn new(id: Uuid, until: Duration, pull: u64, head: String) -> Self {
        Self {
            id,
            pull,
            head,
            until,
            stop: Revocation::new(),
            state: Mutex::new(Status {
                phase: Phase::Offered,
                decision: None,
                handoff: None,
            }),
        }
    }
    pub fn phase(&self) -> Phase {
        self.state.lock().expect("review state").phase
    }
    fn pending(&self) -> bool {
        matches!(
            self.phase(),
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
        state.handoff = Some(Handoff {
            name,
            ticket: Some(ticket),
        });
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
            Phase::Busy | Phase::SlotBusy | Phase::Stopped | Phase::Failed | Phase::Token(_) => {
                state.phase
            }
            _ => Phase::Closing,
        };
    }
    pub fn finish(&self, outcome: Phase) {
        self.cancel();
        self.state.lock().expect("review state").phase = outcome;
    }
    pub fn progress(&self) -> page::Reply {
        let mut state = self.state.lock().expect("review state");
        if state.phase == Phase::Running {
            if state.decision.as_ref().is_some_and(|d| !d.ended())
                && let Some(delivery) = &mut state.handoff
            {
                return match delivery.ticket.take() {
                    Some(ticket) => page::handoff(&delivery.name, ticket),
                    None => page::address(self.id, &delivery.name),
                };
            }
            return page::progress(self.id, self.pull, Phase::Closing);
        }
        page::progress(self.id, self.pull, state.phase)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_registered_guest_has_a_verified_source_and_reserved_slot() {
        let run = Run::new(
            Uuid::new_v4(),
            boot_time().unwrap() + Duration::from_secs(60),
            42,
            "a".repeat(40),
        );
        let home = || {
            let reply = page::home(
                "acme/shop",
                Some(43),
                Some(Inbox::Unchecked),
                true,
                Some(&run),
            );
            String::from_utf8(reply.into_body().to_vec()).unwrap()
        };
        assert!(run.confirm());
        assert!(home().contains("Checking availability"));
        run.bind(Revocation::new()).unwrap();
        let pending = home();
        assert!(pending.contains("Files pending verification"));
        assert!(!pending.contains("Reserved for this preview"));
        run.started();
        let boot = home();
        assert!(boot.contains("Files verified for this revision"));
        assert!(boot.contains("Reserved for this preview"));
        assert!(run.ready(
            "preview.example".into(),
            String::from("private ticket").into()
        ));
        let running = home();
        assert!(running.contains("Running") && running.contains("before reviewing #43"));
        assert!(!running.contains("private ticket") && !running.contains("preview.example"));
        let next = || String::from_utf8(run.progress().into_body().to_vec()).unwrap();
        let first = next();
        assert!(first.contains("private ticket") && first.contains("preview.example"));
        let again = next();
        assert!(again.contains("https://preview.example/") && again.contains("Stop preview"));
        assert!(!again.contains("private ticket") && !again.contains("/_parcela/admit"));
        assert!(!again.contains("href=\"https://preview.example"));
        run.cancel();
        let stopped = next();
        assert!(!stopped.contains("preview.example") && !stopped.contains("private ticket"));
        assert!(home().contains("Awaiting cleanup"));
    }

    #[test]
    fn only_one_confirmation_and_stop_never_misses_a_late_decision() {
        let run = Arc::new(Run::new(
            Uuid::new_v4(),
            boot_time().unwrap() + Duration::from_secs(5),
            42,
            "a".repeat(40),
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
        assert!(!Run::new(Uuid::new_v4(), Duration::ZERO, 42, "a".repeat(40)).confirm());
    }
}
