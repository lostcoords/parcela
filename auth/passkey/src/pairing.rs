//! A single owner terminal can invite one browser for up to five minutes.
//! A new sign-in is still required after the terminal approves registration.
use super::*;
use std::sync::Weak;
use webauthn_rs::prelude::{
    CreationChallengeResponse, PasskeyRegistration, RegisterPublicKeyCredential,
};

const PAIR: Duration = Duration::from_secs(300);

/// Owned by the authenticated interactive terminal handler. Dropping it on
/// disconnect or denial closes this window. It is never a browser token.
#[must_use]
pub struct Window(Arc<()>);

/// Show the peer and account to the owner on the same terminal. The visitor
/// sees only the short comparison code, which cannot authorize a request.
pub struct Review<'a> {
    pub scope: &'a Scope,
    pub peer: &'a Peer,
    pub code: &'a str,
    pub remaining: Duration,
}

pub(super) struct Pairing {
    terminal: Weak<()>,
    end: Duration,
    step: Step,
}

enum Step {
    Open,
    Register {
        browser: Browser,
        state: PasskeyRegistration,
        handle: Uuid,
    },
    Compare {
        browser: Browser,
        record: Box<Record>,
        code: String,
    },
}

impl Pairing {
    fn live(&self) -> bool {
        let current = now();
        self.terminal.strong_count() != 0
            && current < self.end
            && match &self.step {
                Step::Open => true,
                Step::Register { browser, .. } | Step::Compare { browser, .. } => {
                    current < browser.expires
                }
            }
    }

    fn owns(&self, window: &Window) -> bool {
        self.live() && self.terminal.ptr_eq(&Arc::downgrade(&window.0))
    }

    pub(super) fn matches(&self, peer: &Peer) -> bool {
        match &self.step {
            Step::Open => false,
            Step::Register { browser, .. } | Step::Compare { browser, .. } => &browser.peer == peer,
        }
    }
}

impl Agent {
    /// Only the owner socket may invoke this. The machine edge must reserve
    /// one unambiguous pairing destination before forwarding any ceremony.
    pub fn invite(&mut self) -> Result<Window> {
        require(
            self.edge.live()
                && self.devices.len() < LIMIT
                && !self.pairing.as_ref().is_some_and(Pairing::live),
        )?;
        let terminal = Window(Arc::new(()));
        self.pairing = Some(Pairing {
            terminal: Arc::downgrade(&terminal.0),
            end: now() + PAIR,
            step: Step::Open,
        });
        Ok(terminal)
    }

    pub fn begin_registration(
        &mut self,
        peer: &Peer,
    ) -> Result<Challenge<CreationChallengeResponse>> {
        self.attempt(peer)?;
        require(!self.devices.contains_key(&peer.node))?;
        let p = self.pairing.as_mut().ok_or(Denied)?;
        require(p.live() && matches!(p.step, Step::Open))?;
        // A random user handle prevents pre-authentication account discovery.
        // Do not include other credentials in the public exclusion list.
        let handle = Uuid::new_v4();
        let (options, state) = self
            .verifier
            .start_passkey_registration(handle, "Parcela", "Parcela", None)
            .map_err(|_| Denied)?;
        let (browser, challenge) = Browser::issue(peer, options);
        p.step = Step::Register {
            browser,
            state,
            handle,
        };
        Ok(challenge)
    }

    pub fn finish_registration(
        &mut self,
        peer: &Peer,
        cookie: &[u8],
        body: &[u8],
    ) -> Result<String> {
        require(self.connected(peer))?;
        let p = self.pairing.as_mut().ok_or(Denied)?;
        require(
            p.live()
                && matches!(&p.step, Step::Register { browser, .. } if browser.accepts(peer, cookie)),
        )?;
        // Consume before parsing the response. Failure never reuses a challenge.
        let Step::Register {
            browser,
            state,
            handle,
        } = std::mem::replace(&mut p.step, Step::Open)
        else {
            return Err(Denied);
        };
        let response: RegisterPublicKeyCredential = decode(body)?;
        require(response.type_ == "public-key")?;
        exact_client(&response.response.client_data_json, &self.origin)?;
        let passkey = self
            .verifier
            .finish_passkey_registration(&response, &state)
            .map_err(|_| Denied)?;
        require(
            self.edge.live()
                && p.live()
                && browser.accepts(peer, cookie)
                && passkey.cred_id() == &response.raw_id,
        )?;
        let record = Record {
            scope: self.scope.clone(),
            node: peer.node.clone(),
            user: peer.user,
            handle,
            passkey,
        };
        let bits = Uuid::new_v4().as_u128() as u32;
        let code = format!("{:04X}-{:04X}", bits >> 16, bits & 0xffff);
        p.end = p.end.min(browser.expires);
        p.step = Step::Compare {
            browser,
            record: Box::new(record),
            code: code.clone(),
        };
        Ok(code)
    }

    pub fn review(&self, window: &Window) -> Result<Option<Review<'_>>> {
        let p = self.pairing.as_ref().ok_or(Denied)?;
        require(self.edge.live() && p.owns(window))?;
        Ok(match &p.step {
            Step::Compare { browser, code, .. } => Some(Review {
                scope: &self.scope,
                peer: &browser.peer,
                code,
                remaining: p.end.saturating_sub(now()),
            }),
            _ => None,
        })
    }

    /// Called on the owner socket. Each call to current must independently
    /// query live transport evidence and return None on an unknown outcome.
    /// The commit callback must atomically reserve the unique peer and
    /// credential digest across enrollments and persist the account record.
    /// Refusal, timeout, a race or an uncertain outcome must return Denied.
    pub(super) fn confirm(
        &mut self,
        window: Window,
        code: &str,
        current: impl Fn() -> Option<Peer>,
        commit: impl FnOnce(&Record, &mut CommitGuard<'_>) -> Result<()>,
    ) -> Result<(Record, channel::Approval)> {
        require(self.pairing.as_ref().is_some_and(|p| p.owns(&window)))?;
        let p = self.pairing.take().ok_or(Denied)?;
        let Step::Compare {
            browser,
            record,
            code: shown,
        } = p.step
        else {
            return Err(Denied);
        };
        require(code == shown)?;
        self.check_new(&record)?;
        let approval = CommitGuard::run(&self.edge, &browser.peer, p.end, &current, |guard| {
            commit(&record, guard)
        })?;
        Ok((*record, approval))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_and_browser_challenge_have_independent_deadlines() {
        let mut agent = Agent::new(
            Scope::new(
                Uuid::new_v4(),
                Uuid::new_v4(),
                "test",
                "parcela-a.tail-test.ts.net",
            )
            .unwrap(),
            [],
        )
        .unwrap();
        let channel = agent.attach(Uuid::new_v4()).unwrap();
        let owner = agent.invite().unwrap();
        let p = Peer::verified(channel.epoch(), "test", "node", 17, 4).unwrap();
        let _ = agent.begin_registration(&p).unwrap();
        let pending = agent.pairing.as_mut().unwrap();
        let Step::Register { browser, .. } = &mut pending.step else {
            panic!("expected registration")
        };
        assert!(browser.expires < pending.end && pending.end <= now() + Duration::from_secs(300));
        let cookie = b"0000000000000000000000000000000000000000000000000000000000000000";
        browser.digest = Sha256::digest(cookie).into();
        assert!(browser.accepts(&p, cookie));
        browser.expires = now();
        assert!(!browser.accepts(&p, cookie));
        pending.end = now();
        assert!(agent.review(&owner).is_err());
        assert!(
            agent
                .confirm(
                    owner,
                    "1234-1234",
                    || Some(p.clone()),
                    |_, _| panic!("expired")
                )
                .is_err()
        );
        let _replacement = agent.invite().unwrap();
    }
}
