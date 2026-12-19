//! Gate E reviewer policy. The trusted service owns these objects. No user
//! token, browser credential, or client-supplied destination enters the VM.
mod github;
mod login;
#[cfg(test)]
mod tests;

use super::budget::Approved;
use crate::ingress::elapsed;
use anyhow::{Context, Result, ensure};
pub use github::{Access, Details, Exchange, GitHub, Pull, Review};
use hyper::HeaderMap;
use login::{Challenge, Session};
pub use login::{Login, Redirect, Revocation};
use std::{
    collections::{BTreeSet, HashMap},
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

/// All deadlines use CLOCK_BOOTTIME. Begin checks before contacting GitHub.
/// The trusted controller must withdraw on errors and independently enforce
/// deadlines while the GitHub client is waiting for a response.
pub struct Authority<G: GitHub> {
    client: G,
    policy: Policy,
    challenges: HashMap<Key, Challenge>,
    sessions: HashMap<Key, Session<G::User>>,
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
    offer: Offer,
    key: Key,
    session: Uuid,
    peer: Uuid,
    revoked: Revocation,
    stage: Stage,
    checked_at: Duration,
    valid_until: Duration,
    guest_until: Duration,
    now: Clock,
}

impl Launch {
    pub fn run(&self) -> Uuid {
        self.offer.operation
    }

    pub fn session(&self) -> Uuid {
        self.session
    }

    pub fn peer(&self) -> Uuid {
        self.peer
    }

    pub fn details(&self) -> &Details {
        &self.offer.details
    }

    pub fn checked_at(&self) -> Duration {
        self.checked_at
    }

    pub fn valid_until(&self) -> Duration {
        self.valid_until
    }

    /// First delivery requires a successful check after boot. Never use a
    /// successful preflight alone to open the preview.
    pub fn live(&self) -> bool {
        self.stage == Stage::Serving
            && !self.revoked.ended()
            && (self.now)().is_ok_and(|now| now < self.valid_until)
    }

    pub fn stop(&mut self) {
        self.stage = Stage::Closed;
    }
}

impl<G: GitHub> Authority<G> {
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
        let details = self.policy.inspect(&self.client, session, pull, inputs)?;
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
        session.offer = Some(offer.clone());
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
        let offer = session
            .offer
            .take_if(|o| o.operation == operation)
            .context("stale review operation")?;
        ensure!(
            accept_browser_code && start < offer.expires_at,
            "explicit review consent required"
        );
        let id = session.id;
        let revoked = session.revoked.clone();
        let until = session.until;
        self.verify(key, &offer.details, inputs, start, offer.expires_at)?;
        let d = &offer.details;
        let approved = Approved {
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
                offer,
                key,
                session: id,
                peer: browser.peer,
                revoked,
                stage: Stage::Reserved,
                checked_at: start,
                valid_until: (start + CONFIRM).min(until),
                guest_until: Duration::ZERO,
                now: self.now,
            },
        ))
    }

    /// Recheck the actual trusted inputs immediately before starting the
    /// sandbox. A failed attempt consumes this launch.
    pub fn before_boot(&self, launch: &mut Launch, peer: Uuid, inputs: &Inputs) -> Result<()> {
        self.refresh(launch, peer, inputs, true)
    }

    /// Call after boot before giving out any ticket, then before each
    /// authorization deadline. On failure the launch cannot be revived.
    pub fn recheck(&self, launch: &mut Launch, peer: Uuid, inputs: &Inputs) -> Result<()> {
        self.refresh(launch, peer, inputs, false)
    }

    fn refresh(&self, launch: &mut Launch, peer: Uuid, inputs: &Inputs, boot: bool) -> Result<()> {
        let stage = std::mem::replace(&mut launch.stage, Stage::Closed);
        let start = (self.now)()?;
        ensure!(
            launch.peer == peer
                && !launch.revoked.ended()
                && start < launch.valid_until
                && if boot {
                    stage == Stage::Reserved
                } else {
                    matches!(stage, Stage::Boot | Stage::Serving)
                },
            "stale review launch"
        );
        let until = self.verify(
            launch.key,
            launch.details(),
            inputs,
            start,
            launch.valid_until,
        )?;
        if boot {
            launch.guest_until = start + GUEST;
        }
        launch.checked_at = start;
        launch.valid_until = until.min(launch.guest_until);
        launch.stage = if boot { Stage::Boot } else { Stage::Serving };
        Ok(())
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
        let current = self
            .policy
            .inspect(&self.client, session, expected.pull, inputs)?;
        let now = (self.now)()?;
        let until = (start + CHECK).min(session.until);
        ensure!(
            session.active(now) && now < prior && now < until && current == *expected,
            "review changed or expired"
        );
        Ok(until)
    }
}
