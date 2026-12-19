//! Typed boundary to the trusted GitHub App client. The HTTP transport must
//! reject incomplete, malformed or mismatched responses and redact errors.
//! Never pass a user handle to the preview, guest, source reader or reporter.
mod app;
pub(super) mod metadata;
pub use app::{GitHubApp, GitHubUser};

use super::{Action, Authority, Inputs, Policy, Revocation, State, https, login::Reviewer};
use crate::project::config::dns_label;
use anyhow::{Result, ensure};
use std::time::Duration;

/// Negative evidence can arrive before the remaining provider calls.
/// Discard affected decisions immediately, even when the next read stalls.
#[derive(Clone, Copy)]
pub enum Evidence<'a> {
    RepositoryLost,
    ReviewerLost(u64),
    DefaultBranch(&'a str),
    Pull(&'a Pull),
}

pub type Observer<'a> = &'a dyn Fn(Evidence<'_>);

/// The absolute boot-clock deadline and the cancellation signals for a
/// single reviewer read. Only confirmation has an independent Stop signal
/// before the broker can attach the verified decision to its run.
#[derive(Clone, Copy)]
pub struct ReadLimit<'a> {
    pub until: Duration,
    pub(super) session: &'a Revocation,
    pub(super) decision: Option<&'a Revocation>,
    pub(super) stop: Option<&'a Revocation>,
}

impl<'a> ReadLimit<'a> {
    pub(super) fn session<U>(reviewer: &'a Reviewer<U>) -> Self {
        Self {
            until: reviewer.until,
            session: &reviewer.revoked,
            decision: None,
            stop: None,
        }
    }

    pub fn active(&self, now: Duration) -> bool {
        now < self.until
            && !self.session.ended()
            && !self.decision.is_some_and(Revocation::ended)
            && !self.stop.is_some_and(Revocation::ended)
    }
}

pub trait GitHub {
    type User;

    /// POST the code, verifier, fixed redirect, client ID and repository ID
    /// using the App's own credential. Keep the result server-side.
    fn exchange(&self, request: Exchange<'_>) -> Result<Self::User>;

    /// Fresh authenticated user, repository and role for that exact user.
    fn access(&self, user: &Self::User, slug: &str, observe: Observer<'_>) -> Result<Access>;

    /// Fresh pull and all its reviews, oldest first. No cached listing.
    fn pull(
        &self,
        user: &Self::User,
        slug: &str,
        number: u64,
        observe: Observer<'_>,
    ) -> Result<Pull>;

    /// Network adapters must interrupt blocked reads on expiry or withdrawal.
    /// Synchronous in-memory providers need no separate I/O driver.
    fn access_until(
        &self,
        user: &Self::User,
        slug: &str,
        observe: Observer<'_>,
        _limit: Option<ReadLimit<'_>>,
    ) -> Result<Access> {
        self.access(user, slug, observe)
    }

    fn pull_until(
        &self,
        user: &Self::User,
        slug: &str,
        number: u64,
        observe: Observer<'_>,
        _limit: Option<ReadLimit<'_>>,
    ) -> Result<Pull> {
        self.pull(user, slug, number, observe)
    }
}

pub struct Exchange<'a> {
    pub client_id: &'a str,
    pub repository_id: u64,
    pub redirect_uri: &'a str,
    pub code: &'a str,
    pub code_verifier: &'a str,
}

pub struct Access {
    pub actor: u64,
    pub permission_user: u64,
    pub role_name: String,
    pub repository: u64,
    pub slug: String,
    pub private: bool,
    pub default_branch: String,
}

pub struct Pull {
    pub id: u64,
    pub number: u64,
    pub author: u64,
    pub open: bool,
    pub draft: bool,
    pub head_repository: u64,
    pub base_repository: u64,
    pub base_branch: String,
    pub head: String,
    pub base: String,
    pub reviews: Vec<Review>,
    pub complete: bool,
}

pub struct Review {
    pub id: u64,
    pub actor: u64,
    pub state: String,
    pub commit: String,
}

/// Only metadata for rendering in the trusted UI. Treat branch names as text.
#[derive(Clone, PartialEq, Eq)]
pub struct Details {
    pub repository: u64,
    pub slug: String,
    pub pull: u64,
    pub pull_id: u64,
    pub author: u64,
    pub actor: u64,
    pub review_id: u64,
    pub head: String,
    pub base: String,
    pub base_branch: String,
    pub inputs: Inputs,
}

pub(super) fn digest(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && !value.bytes().all(|b| b == b'0')
}

// Stable numeric IDs must survive a JSON round trip through a browser.
pub(super) fn safe_id(id: u64) -> bool {
    (1..(1 << 53)).contains(&id)
}

pub(super) fn segment(value: &str) -> bool {
    (1..=100).contains(&value.len())
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

impl Policy {
    pub(in crate::review) fn validate(&self, fixture: bool) -> Result<()> {
        let host = if fixture {
            let (host, port) = self
                .control
                .split_once(':')
                .ok_or_else(|| anyhow::anyhow!("missing test port"))?;
            ensure!(
                host == "review.localhost"
                    && port
                        .parse::<u16>()
                        .is_ok_and(|p| p >= 1024 && p.to_string() == port),
                "invalid fixture control site"
            );
            host
        } else {
            ensure!(
                !self.control.ends_with(".localhost"),
                "fixture-only hostname"
            );
            self.control.as_str()
        };
        ensure!(
            host.contains('.')
                && host.len() <= 253
                && host.split('.').all(|s| dns_label(s).is_ok())
                && host
                    .rsplit('.')
                    .next()
                    .is_some_and(|s| s.bytes().any(|b| b.is_ascii_alphabetic())),
            "invalid control site"
        );
        ensure!(
            (1..=128).contains(&self.client_id.len())
                && self.client_id.bytes().all(|b| b.is_ascii_alphanumeric()),
            "invalid GitHub App client ID"
        );
        ensure!(
            self.slug
                .split_once('/')
                .is_some_and(|(owner, repo)| segment(owner) && segment(repo))
                && self.repository > 0
                && !self.account.is_nil()
                && [&self.reviewers, &self.authors]
                    .iter()
                    .all(|ids| !ids.is_empty() && !ids.contains(&0)),
            "invalid review policy"
        );
        Ok(())
    }

    fn details(
        &self,
        pull: &Pull,
        number: u64,
        default_branch: &str,
        actor: u64,
        inputs: &Inputs,
    ) -> Result<Details> {
        ensure!(
            pull.number == number
                && pull.id > 0
                && pull.open
                && !pull.draft
                && pull.author != actor
                && self.authors.contains(&pull.author)
                && pull.head_repository == self.repository
                && pull.base_repository == self.repository
                && pull.base_branch == default_branch
                && digest(&pull.head, 40)
                && digest(&pull.base, 40)
                && pull.complete
                && pull.reviews.len() <= 100,
            "pull request ineligible or incomplete"
        );
        let review = pull
            .reviews
            .iter()
            .rev()
            .find(|r| r.actor == actor)
            .filter(|r| r.id > 0 && r.state == "APPROVED" && r.commit == pull.head)
            .ok_or_else(|| anyhow::anyhow!("latest review must approve this exact commit"))?;
        Ok(Details {
            repository: self.repository,
            slug: self.slug.clone(),
            pull: number,
            pull_id: pull.id,
            author: pull.author,
            actor,
            review_id: review.id,
            head: pull.head.clone(),
            base: pull.base.clone(),
            base_branch: pull.base_branch.clone(),
            inputs: inputs.clone(),
        })
    }
}

// While an inspection is waiting it has no pin yet. Remember only the
// overlapping facts that its result must match. Conflicts discard the action
// permanently, including a changed head followed by restoration.
#[derive(Default)]
pub(super) struct Overlap {
    branch: Option<String>,
    revision: Option<(u64, u64, String, String)>,
    approval: Option<(u64, Inputs)>,
}

fn agrees<T: PartialEq>(slot: &mut Option<T>, value: T) -> bool {
    if let Some(first) = slot {
        return *first == value;
    }
    *slot = Some(value);
    true
}

impl Overlap {
    fn branch(&mut self, name: &str) -> bool {
        (1..=255).contains(&name.len()) && agrees(&mut self.branch, name.to_owned())
    }

    fn accepts(&mut self, number: u64, repository: u64, event: Evidence<'_>) -> bool {
        match event {
            Evidence::DefaultBranch(branch) => self.branch(branch),
            Evidence::Pull(pr) if pr.number == number => {
                pr.open
                    && !pr.draft
                    && pr.head_repository == repository
                    && pr.base_repository == repository
                    && self.branch(&pr.base_branch)
                    && digest(&pr.head, 40)
                    && digest(&pr.base, 40)
                    && agrees(
                        &mut self.revision,
                        (pr.id, pr.author, pr.head.clone(), pr.base.clone()),
                    )
            }
            _ => true,
        }
    }
}

impl<U> State<U> {
    fn observe(&mut self, policy: &Policy, evidence: Evidence<'_>) {
        match evidence {
            Evidence::RepositoryLost => self.deny_callbacks(None),
            Evidence::ReviewerLost(user) if policy.reviewers.contains(&user) => {
                self.deny_callbacks(Some(user))
            }
            _ => {}
        }
        let lost = |actor| match evidence {
            Evidence::RepositoryLost => true,
            Evidence::ReviewerLost(user) => user == actor,
            _ => false,
        };
        for session in self.sessions.values_mut() {
            if lost(session.reviewer.actor) {
                session.reviewer.revoked.revoke();
            }
            if let Action::Inspecting {
                pull,
                evidence: pending,
                ..
            } = &mut session.action
                && !pending.accepts(*pull, policy.repository, evidence)
            {
                session.action = Action::Idle;
            }
        }
        for pin in self
            .pins
            .values()
            .flatten()
            .filter_map(std::sync::Weak::upgrade)
        {
            let d = &pin.offer.details;
            let changed = match evidence {
                Evidence::DefaultBranch(branch) => branch != d.base_branch,
                Evidence::Pull(pr) => {
                    pr.number == d.pull
                        && (!pr.open
                            || pr.draft
                            || pr.id != d.pull_id
                            || pr.author != d.author
                            || pr.head_repository != d.repository
                            || pr.base_repository != d.repository
                            || pr.base_branch != d.base_branch
                            || pr.base != d.base
                            || pr.head != d.head)
                }
                _ => lost(d.actor),
            };
            if changed {
                pin.revoked.revoke();
            }
        }
    }
}

impl<G: GitHub> Authority<G> {
    pub(in crate::review) fn observe(&self, evidence: Evidence<'_>) {
        self.state().observe(&self.policy, evidence);
    }

    pub(super) fn check_access(
        &self,
        user: &G::User,
        limit: Option<ReadLimit<'_>>,
    ) -> Result<Access> {
        let access = self
            .client
            .access_until(user, &self.policy.slug, &|event| self.observe(event), limit)
            .map_err(|error| https::redacted(error, "GitHub membership unavailable"))?;
        if !access.private
            || access.repository != self.policy.repository
            || !self.policy.slug.eq_ignore_ascii_case(&access.slug)
            || access.default_branch.is_empty()
            || access.default_branch.len() > 255
            || access.default_branch.chars().any(char::is_control)
        {
            self.observe(Evidence::RepositoryLost);
            anyhow::bail!("private review access denied");
        }
        self.observe(Evidence::DefaultBranch(&access.default_branch));
        if access.permission_user != access.actor
            || !self.policy.reviewers.contains(&access.actor)
            || !matches!(access.role_name.as_str(), "maintain" | "admin")
        {
            self.observe(Evidence::ReviewerLost(access.actor));
            anyhow::bail!("private review access denied");
        }
        Ok(access)
    }

    pub(super) fn decision(
        &self,
        session: &Reviewer<G::User>,
        number: u64,
        inputs: &Inputs,
        limit: ReadLimit<'_>,
    ) -> Result<Details> {
        ensure!(
            number > 0 && digest(&inputs.image, 64) && dns_label(&inputs.scope).is_ok(),
            "invalid review inputs"
        );
        let actor = session.actor;
        ensure!(limit.active((self.now)()?), "review withdrawn");
        // A local withdrawal conveys no evidence against another approval.
        // Keep rejecting actual provider failures, even if Stop raced them.
        let interrupted = |error: &anyhow::Error| {
            error.is::<https::Interrupted>() && (self.now)().is_ok_and(|now| !limit.active(now))
        };
        let access = self
            .check_access(&session.user, Some(limit))
            .and_then(|access| {
                ensure!(access.actor == actor, "reviewer changed");
                Ok(access)
            })
            .inspect_err(|error| {
                if !interrupted(error) {
                    session.revoked.revoke();
                }
            })?;
        ensure!(limit.active((self.now)()?), "review withdrawn");
        let pull = self.client.pull_until(
            &session.user,
            &self.policy.slug,
            number,
            &|event| self.observe(event),
            Some(limit),
        );
        if pull.as_ref().is_err_and(interrupted) {
            anyhow::bail!("review withdrawn");
        }
        // An incomplete review list can accompany a changed head. Never
        // leave another session's old decision live after a failed read.
        let current = |reviewer| {
            let pull = pull
                .as_ref()
                .map_err(|_| anyhow::anyhow!("GitHub review unavailable"))?;
            self.policy
                .details(pull, number, &access.default_branch, reviewer, inputs)
        };
        let mut state = self.state();
        if let Ok(pr) = &pull {
            state.observe(&self.policy, Evidence::Pull(pr));
        }
        for session in state.sessions.values_mut() {
            if let Action::Inspecting { pull, evidence, .. } = &mut session.action
                && *pull == number
                && !current(session.reviewer.actor).is_ok_and(|details| {
                    agrees(&mut evidence.approval, (details.review_id, details.inputs))
                })
            {
                session.action = Action::Idle;
            }
        }
        if let Some(decisions) = state.pins.get(&number) {
            for pin in decisions.iter().filter_map(std::sync::Weak::upgrade) {
                let expected = &pin.offer.details;
                if !current(expected.actor).is_ok_and(|details| details == *expected) {
                    pin.revoked.revoke();
                }
            }
        }
        current(actor)
    }
}
