//! Gate E reviewer policy. The trusted service owns these objects. No user
//! token, browser credential, or client-supplied destination enters the VM.
mod github;
pub(super) mod https;
mod login;
#[cfg(test)]
mod tests;

use super::budget::Approved;
use crate::ingress::elapsed;
use anyhow::{Context, Result, ensure};
pub(super) use github::metadata::{PullRequest, Repository};
pub use github::{
    Access, Details, Evidence, Exchange, GitHub, GitHubApp, GitHubUser, Observer, Pull, Review,
};
use hyper::HeaderMap;
#[cfg(feature = "private-ingress")]
pub(super) use login::{CLEAR_BINDING, CLEAR_SESSION};
use login::{Challenge, Session};
pub use login::{Login, Redirect, Revocation};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Weak},
    time::Duration,
};
use uuid::Uuid;

type Key = [u8; 32];
type Clock = fn() -> std::io::Result<Duration>;
const CONFIRM: Duration = Duration::from_secs(60);
const CHECK: Duration = Duration::from_secs(20);
const GUEST: Duration = Duration::from_secs(300);

/// Immutable for this service instance. Replace the authority on policy
/// change, dropping its sessions and invalidating all associated launches.
pub struct Policy {
    pub control: String,
    pub client_id: String,
    pub account: Uuid,
    pub repository: u64,
    pub slug: String,
    pub reviewers: BTreeSet<u64>,
    pub authors: BTreeSet<u64>,
}

/// Trusted source policy version and boot manifest SHA-256. Never accept
/// these from an app or from the contents of the confirmation form.
#[derive(Clone, PartialEq, Eq)]
pub struct Inputs {
    pub scope: String,
    pub image: String,
}

/// A peer incarnation assigned by the authenticated private transport.
/// The edge already matched SNI and authority on the dedicated control site.
#[derive(Clone, Copy)]
pub struct Browser<'a> {
    pub peer: Uuid,
    pub headers: &'a HeaderMap,
}

#[derive(Clone)]
pub struct Offer {
    pub operation: Uuid,
    pub details: Details,
    pub expires_at: Duration,
}

// A fresh observation in any session must invalidate conflicting decisions
// immediately. Index weak references so discarded offers and busy launches
// do not retain metadata or resurrect a previous decision.
struct Pin {
    offer: Offer,
    revoked: Revocation,
}

type Pins = HashMap<u64, Vec<Weak<Pin>>>;

/// All deadlines use CLOCK_BOOTTIME. Begin checks before contacting GitHub.
/// The trusted controller must withdraw on errors and independently enforce
/// deadlines while the GitHub client is waiting for a response.
pub struct Authority<G: GitHub> {
    client: G,
    policy: Policy,
    challenges: HashMap<Key, Challenge>,
    sessions: HashMap<Key, Session<G::User>>,
    pins: Pins,
    now: Clock,
}

#[derive(PartialEq, Eq)]
enum Stage {
    Reserved,
    Boot,
    Serving,
    Closed,
}

pub struct Launch {
    account: Uuid,
    pin: Arc<Pin>,
    key: Key,
    session: Uuid,
    peer: Uuid,
    revoked: Revocation,
    stage: Stage,
    sequence: u64,
    checked_at: Duration,
    confirm_by: Duration,
    valid_until: Duration,
    guest_until: Duration,
    now: Clock,
}

// A blocking GitHub request must never own the guest or keep its
// cancellation handle locked. Only the latest result for this exact
// decision can be applied, and only before the previous deadline.
pub(super) struct Probe {
    key: Key,
    pin: Arc<Pin>,
    sequence: u64,
    start: Duration,
    prior: Duration,
}

pub(super) struct Verified {
    probe: Probe,
    until: Duration,
}

impl Launch {
    pub(super) fn probe(&mut self, peer: Uuid) -> Result<Probe> {
        let start = (self.now)()?;
        ensure!(
            peer == self.peer
                && matches!(self.stage, Stage::Boot | Stage::Serving)
                && !self.revoked.ended()
                && !self.pin.revoked.ended()
                && (self.checked_at..self.valid_until).contains(&start),
            "stale review launch"
        );
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("review sequence exhausted")?;
        Ok(Probe {
            key: self.key,
            pin: self.pin.clone(),
            sequence: self.sequence,
            start,
            prior: self.valid_until,
        })
    }

    pub(super) fn apply(&mut self, proof: Verified) -> Result<()> {
        let probe = proof.probe;
        let now = (self.now)()?;
        let until = proof.until.min(self.guest_until);
        ensure!(
            Arc::ptr_eq(&probe.pin, &self.pin)
                && self.sequence == probe.sequence
                && self.valid_until == probe.prior
                && matches!(self.stage, Stage::Boot | Stage::Serving)
                && !self.pin.revoked.ended()
                && !self.revoked.ended()
                && (probe.start..until.min(probe.prior)).contains(&now),
            "stale review check"
        );
        self.checked_at = probe.start;
        self.valid_until = until;
        self.stage = Stage::Serving;
        Ok(())
    }

    pub fn run(&self) -> Uuid {
        self.pin.offer.operation
    }

    pub fn session(&self) -> Uuid {
        self.session
    }

    pub fn peer(&self) -> Uuid {
        self.peer
    }

    pub fn details(&self) -> &Details {
        &self.pin.offer.details
    }

    /// Monitor alongside the login's revocation and the absolute deadline.
    /// A different control session can observe a dismissal before our poll.
    pub fn revocation(&self) -> Revocation {
        self.pin.revoked.clone()
    }

    /// Logout, peer expiry and service shutdown can end the login while
    /// the individual review decision remains valid.
    pub fn session_revocation(&self) -> Revocation {
        self.revoked.clone()
    }

    pub fn checked_at(&self) -> Duration {
        self.checked_at
    }

    pub fn valid_until(&self) -> Duration {
        self.valid_until
    }

    /// Original confirmation boundary. A new authorization check can
    /// extend the attachment window only for a guest that already started.
    pub(super) fn confirm_by(&self) -> Duration {
        self.confirm_by
    }

    pub(super) fn can_spawn(&self) -> bool {
        self.boot_remaining().is_some() && (self.now)().is_ok_and(|now| now < self.confirm_by)
    }

    fn remaining(&self) -> Option<Duration> {
        let now = (self.now)().ok()?;
        (!self.revoked.ended()
            && !self.pin.revoked.ended()
            && (self.checked_at..self.valid_until).contains(&now))
        .then(|| self.valid_until - now)
    }

    pub(super) fn preparing(&self, account: Uuid) -> Result<()> {
        ensure!(
            self.account == account && self.stage == Stage::Reserved && self.remaining().is_some(),
            "review preparation unavailable"
        );
        Ok(())
    }

    /// Remaining time from the last positive pre-boot check. A failed
    /// clock read, suspend past the deadline or either revocation ends it.
    /// Recheck immediately before spawn and throughout channel attachment.
    pub fn boot_remaining(&self) -> Option<Duration> {
        if self.stage != Stage::Boot {
            return None;
        }
        self.remaining()
    }

    /// First delivery requires a successful check after boot. Never use a
    /// successful preflight alone to open the preview.
    pub fn live(&self) -> bool {
        self.stage == Stage::Serving && self.remaining().is_some()
    }

    pub fn stop(&mut self) {
        self.stage = Stage::Closed;
        self.pin.revoked.revoke();
    }
}

impl<G: GitHub> Authority<G> {
    pub(in crate::review) fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn new(policy: Policy, client: G) -> Result<Self> {
        Self::build(policy, client, false)
    }

    /// Only for a synthetic reviewer on the isolated review.localhost site.
    pub fn local_fixture(policy: Policy, client: G) -> Result<Self> {
        Self::build(policy, client, true)
    }

    fn build(policy: Policy, client: G, fixture: bool) -> Result<Self> {
        policy.validate(fixture)?;
        Ok(Self {
            policy,
            client,
            challenges: HashMap::new(),
            sessions: HashMap::new(),
            pins: HashMap::new(),
            now: elapsed,
        })
    }

    /// Create a fresh short-lived decision for display. Only the server copy
    /// is authoritative. Preparing another offer replaces the previous one.
    pub fn inspect(&mut self, browser: Browser<'_>, pull: u64, inputs: &Inputs) -> Result<Offer> {
        let start = (self.now)()?;
        let key = self.authenticate(browser, start)?;
        let session = self.sessions.get_mut(&key).context("review session lost")?;
        session.offer = None;
        let session = self.sessions.get(&key).context("review session lost")?;
        let details = self.decision(session, pull, inputs)?;
        let session = self.sessions.get_mut(&key).context("review session lost")?;
        let now = (self.now)()?;
        ensure!(
            session.active(now) && now < start + CHECK,
            "review inspection expired"
        );
        let offer = Offer {
            operation: Uuid::new_v4(),
            details,
            expires_at: (start + CONFIRM).min(session.until),
        };
        let pin = Arc::new(Pin {
            offer: offer.clone(),
            revoked: Revocation::new(),
        });
        self.pins.retain(|_, pins| {
            pins.retain(|pin| pin.strong_count() != 0);
            !pins.is_empty()
        });
        self.pins
            .entry(pull)
            .or_default()
            .push(Arc::downgrade(&pin));
        session.offer = Some(pin);
        Ok(offer)
    }

    /// Consume once on an explicit same-origin action, including on denial
    /// or an interrupted provider check. Reserve immediately or discard.
    pub fn confirm(
        &mut self,
        browser: Browser<'_>,
        operation: Uuid,
        accept_browser_code: bool,
        inputs: &Inputs,
    ) -> Result<(Approved, Launch)> {
        let start = (self.now)()?;
        let key = self.authenticate(browser, start)?;
        let session = self.sessions.get_mut(&key).context("review session lost")?;
        let pin = session
            .offer
            .take_if(|p| p.offer.operation == operation)
            .context("stale review operation")?;
        ensure!(
            accept_browser_code && !pin.revoked.ended() && start < pin.offer.expires_at,
            "explicit review consent required"
        );
        let id = session.id;
        let revoked = session.revoked.clone();
        let until = session.until;
        self.verify(key, &pin.offer.details, inputs, start, pin.offer.expires_at)?;
        ensure!(!pin.revoked.ended(), "review approval revoked");
        let d = &pin.offer.details;
        let confirm_by = (start + CONFIRM).min(until);
        let approved = Approved {
            confirm_by,
            run: operation,
            account: self.policy.account,
            repository: d.repository,
            pull: d.pull,
            actor: d.actor,
            head: d.head.clone(),
            base: d.base.clone(),
            image: d.inputs.image.clone(),
        };
        Ok((
            approved,
            Launch {
                account: self.policy.account,
                pin,
                key,
                session: id,
                peer: browser.peer,
                revoked,
                stage: Stage::Reserved,
                sequence: 0,
                checked_at: start,
                confirm_by,
                valid_until: confirm_by,
                guest_until: Duration::ZERO,
                now: self.now,
            },
        ))
    }

    /// Recheck the actual trusted inputs immediately before starting the
    /// sandbox. A failed attempt consumes this launch.
    pub fn before_boot(&self, launch: &mut Launch, peer: Uuid, inputs: &Inputs) -> Result<()> {
        let check = || {
            let start = (self.now)()?;
            ensure!(
                launch.peer == peer
                    && launch.stage == Stage::Reserved
                    && !launch.revoked.ended()
                    && !launch.pin.revoked.ended()
                    && (launch.checked_at..launch.valid_until).contains(&start),
                "stale review launch"
            );
            let until = self.verify(
                launch.key,
                launch.details(),
                inputs,
                start,
                launch.valid_until,
            )?;
            ensure!(!launch.pin.revoked.ended(), "review approval revoked");
            Ok((start, until))
        };
        let (start, until) = check().inspect_err(|_| launch.stop())?;
        launch.guest_until = start + GUEST;
        launch.checked_at = start;
        launch.valid_until = until.min(launch.guest_until);
        launch.stage = Stage::Boot;
        Ok(())
    }

    /// Call after boot before giving out any ticket, then before each
    /// authorization deadline. On failure the launch cannot be revived.
    pub fn recheck(&self, launch: &mut Launch, peer: Uuid, inputs: &Inputs) -> Result<()> {
        launch
            .probe(peer)
            .and_then(|probe| self.check(probe, inputs))
            .and_then(|proof| launch.apply(proof))
            .inspect_err(|_| launch.stop())
    }

    pub(super) fn check(&self, probe: Probe, inputs: &Inputs) -> Result<Verified> {
        ensure!(
            !probe.pin.revoked.ended() && (self.now)()? < probe.prior,
            "stale review check"
        );
        let until = self.verify(
            probe.key,
            &probe.pin.offer.details,
            inputs,
            probe.start,
            probe.prior,
        )?;
        ensure!(!probe.pin.revoked.ended(), "review approval revoked");
        Ok(Verified { probe, until })
    }

    fn verify(
        &self,
        key: Key,
        expected: &Details,
        inputs: &Inputs,
        start: Duration,
        prior: Duration,
    ) -> Result<Duration> {
        let session = self.sessions.get(&key).context("review session lost")?;
        ensure!(
            session.active(start) && expected.inputs == *inputs,
            "review inputs changed"
        );
        let current = self.decision(session, expected.pull, inputs)?;
        let now = (self.now)()?;
        let until = (start + CHECK).min(session.until);
        ensure!(
            session.active(now) && now < prior && now < until && current == *expected,
            "review changed or expired"
        );
        Ok(until)
    }
}
