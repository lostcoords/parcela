//! A single owner terminal can invite one browser for up to five minutes.
//! A new sign-in is still required after the terminal approves registration.
use super::*;
use std::sync::Weak;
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
    pub previous: Option<&'a Binding>,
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
        previous: Option<Binding>,
    },
    Compare {
        peer: Peer,
        record: Box<Record>,
        previous: Option<Binding>,
        code: String,
    },
}

impl Pairing {
    fn live(&self) -> bool {
        let current = now();
        self.terminal.strong_count() != 0
            && current < self.end
            && match &self.step {
                Step::Open | Step::Compare { .. } => true,
                Step::Register { browser, .. } => current < browser.expires,
            }
    }

    fn owns(&self, window: &Window) -> bool {
        self.live() && self.terminal.ptr_eq(&Arc::downgrade(&window.0))
    }

    pub(super) fn matches(&self, peer: &Peer) -> bool {
        match &self.step {
            Step::Open => false,
            Step::Register { browser, .. } => &browser.peer == peer,
            Step::Compare {
                peer: candidate, ..
            } => candidate == peer,
        }
    }
}

impl Agent {
    /// Only the owner socket may invoke this. The machine edge must reserve
    /// one unambiguous pairing destination before forwarding any ceremony.
    pub fn invite(&mut self) -> Result<Window> {
        require(self.edge.live() && !self.pairing.as_ref().is_some_and(Pairing::live))?;
        let terminal = Window(Arc::new(()));
        self.pairing = Some(Pairing {
            terminal: Arc::downgrade(&terminal.0),
            end: now() + PAIR,
            step: Step::Open,
        });
        Ok(terminal)
    }

    pub fn begin_registration(&mut self, peer: &Peer) -> Result<Challenge> {
        self.begin_pairing(peer, None)
    }

    pub(super) fn begin_replacement(
        &mut self,
        peer: &Peer,
        previous: Binding,
    ) -> Result<Challenge> {
        self.begin_pairing(peer, Some(previous))
    }

    fn begin_pairing(&mut self, peer: &Peer, previous: Option<Binding>) -> Result<Challenge> {
        self.attempt(peer)?;
        let active = self
            .devices
            .get(&peer.node)
            .map(|device| Binding::of(&device.record));
        require(
            active
                .as_ref()
                .is_none_or(|binding| Some(binding) == previous.as_ref()),
        )?;
        require(self.devices.len() < LIMIT || active.is_some())?;
        require(previous.as_ref().is_none_or(|old| {
            old.scope() == &self.scope && old.node() == peer.node && old.user() == peer.user
        }))?;
        let p = self.pairing.as_mut().ok_or(Denied)?;
        require(p.live() && matches!(p.step, Step::Open))?;
        let (browser, challenge) = Browser::issue(peer)?;
        p.step = Step::Register { browser, previous };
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
        let Step::Register { browser, previous } = std::mem::replace(&mut p.step, Step::Open)
        else {
            return Err(Denied);
        };
        let public_key = decode::<Registration>(body)?.verify(&browser.options, &self.origin)?;
        require(self.edge.live() && p.live() && browser.accepts(peer, cookie))?;
        let record = Record {
            scope: self.scope.clone(),
            node: peer.node.clone(),
            user: peer.user,
            public_key,
        };
        let bits = Uuid::new_v4().as_u128() as u32;
        let code = format!("{:04X}-{:04X}", bits >> 16, bits & 0xffff);
        // The browser challenge has been consumed. The owner has the rest
        // of this invitation to compare the verified peer and code.
        p.step = Step::Compare {
            peer: browser.peer,
            record: Box::new(record),
            previous,
            code: code.clone(),
        };
        Ok(code)
    }

    pub fn review(&self, window: &Window) -> Result<Option<Review<'_>>> {
        let p = self.pairing.as_ref().ok_or(Denied)?;
        require(self.edge.live() && p.owns(window))?;
        Ok(match &p.step {
            Step::Compare {
                peer,
                code,
                previous,
                ..
            } => Some(Review {
                scope: &self.scope,
                peer,
                code,
                previous: previous.as_ref(),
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
            peer,
            record,
            previous,
            code: shown,
        } = p.step
        else {
            return Err(Denied);
        };
        require(code == shown)?;
        if let Some(old) = &previous {
            require(
                self.devices
                    .get(&record.node)
                    .is_none_or(|device| Binding::of(&device.record) == *old)
                    && Binding::of(&record).replaces(old),
            )?;
            record.check(
                &self.scope,
                self.devices
                    .values()
                    .filter(|device| device.record.node != record.node)
                    .map(|device| &device.record),
            )?;
        } else {
            self.check_new(&record)?;
        }
        let devices = &mut self.devices;
        let approval = CommitGuard::run(&self.edge, &peer, p.end, &current, |guard| {
            if previous.is_some() {
                devices.remove(&record.node);
            }
            commit(&record, guard)
        })?;
        Ok((*record, approval))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_keeps_the_existing_key_until_the_owner_confirms() {
        use aws_lc_rs::{
            rand::SystemRandom,
            signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
        };

        fn record(scope: &Scope, peer: &Peer) -> Record {
            let algorithm = &ECDSA_P256_SHA256_FIXED_SIGNING;
            let pkcs8 = EcdsaKeyPair::generate_pkcs8(algorithm, &SystemRandom::new()).unwrap();
            let pair = EcdsaKeyPair::from_pkcs8(algorithm, pkcs8.as_ref()).unwrap();
            Record {
                scope: scope.clone(),
                node: peer.node.clone(),
                user: peer.user,
                public_key: pair.public_key().as_ref().to_vec(),
            }
        }

        let scope = Scope::new(
            Uuid::new_v4(),
            Uuid::new_v4(),
            "test",
            "parcela-a.tail-test.ts.net",
        )
        .unwrap();
        let epoch = Uuid::new_v4();
        let peer = Peer::verified(epoch, "test", "node", 17, 4).unwrap();
        let first = record(&scope, &peer);
        let previous = Binding::of(&first);
        let next = record(&scope, &peer);
        let mut agent = Agent::new(scope, [first]).unwrap();
        let _channel = agent.attach(epoch).unwrap();

        for code in ["wrong", "1234-1234"] {
            let owner = agent.invite().unwrap();
            assert!(agent.begin_registration(&peer).is_err());
            assert!(agent.begin_replacement(&peer, Binding::of(&next)).is_err());
            agent.begin_replacement(&peer, previous.clone()).unwrap();
            agent.pairing.as_mut().unwrap().step = Step::Compare {
                peer: peer.clone(),
                record: Box::new(next.clone()),
                previous: Some(previous.clone()),
                code: "1234-1234".into(),
            };
            let review = agent.review(&owner).unwrap().unwrap();
            assert!(review.previous == Some(&previous));
            let result =
                agent.confirm(owner, code, || Some(peer.clone()), |_, guard| guard.check());
            if code == "wrong" {
                assert!(result.is_err());
                assert!(Binding::of(&agent.devices[peer.node()].record) == previous);
            } else {
                let (replacement, _) = result.unwrap();
                assert!(!agent.devices.contains_key(peer.node()));
                agent.install(replacement);
                assert!(Binding::of(&agent.devices[peer.node()].record) == Binding::of(&next));
            }
        }
    }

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
