//! The live peer selects one profile key. A new challenge proves possession.
use super::*;
use std::sync::Weak;

const SESSION: Duration = Duration::from_secs(8 * 60 * 60);

/// Held server-side behind a separate random session cookie. Neither the
/// browser challenge cookie nor a local dashboard ticket is a session.
#[must_use]
pub struct Session {
    expires: Duration,
    generation: Weak<Peer>,
}

impl Session {
    fn issue(active: &Arc<Peer>) -> Self {
        Self {
            expires: now() + SESSION,
            generation: Arc::downgrade(active),
        }
    }

    fn matches(&self, peer: &Peer, current: &Arc<Peer>) -> bool {
        now() < self.expires
            && current.as_ref() == peer
            && self.generation.ptr_eq(&Arc::downgrade(current))
    }
}

impl Agent {
    pub fn begin_login(&mut self, peer: &Peer) -> Result<Challenge> {
        self.attempt(peer)?;
        let device = self.devices.get_mut(&peer.node).ok_or(Denied)?;
        require(device.record.user == peer.user)?;
        let (browser, challenge) = Browser::issue(peer)?;
        device.challenge = Some(browser);
        Ok(challenge)
    }

    /// A fresh login only reads the approved profile. The caller must
    /// recheck the exact binding and the account's durable record.
    pub(super) fn finish_login(
        &mut self,
        peer: &Peer,
        cookie: &[u8],
        body: &[u8],
        current: impl Fn() -> Option<Peer>,
        commit: impl FnOnce(&Record, &mut CommitGuard<'_>) -> Result<()>,
    ) -> Result<(Session, channel::Approval)> {
        require(self.connected(peer))?;
        let device = self.devices.get_mut(&peer.node).ok_or(Denied)?;
        let pending = device
            .challenge
            .take_if(|a| a.accepts(peer, cookie))
            .ok_or(Denied)?;
        decode::<Assertion>(body)?.verify(
            &pending.options,
            &self.origin,
            &device.record.public_key,
        )?;
        let result = CommitGuard::run(&self.edge, peer, pending.expires, &current, |guard| {
            commit(&device.record, guard)
        });
        if result.is_err() {
            // A loss of authority closes existing sessions too. Retain the
            // durable approval so a healthy connection can prove it again.
            device.active = None;
        }
        let approval = result?;
        // A fresh incarnation requires its own sign-in. Even if a transport
        // loss signal arrives late, never carry a previous session over.
        let generation = match device.active {
            Some(ref current) if current.as_ref() == peer => current,
            _ => device.active.insert(Arc::new(peer.clone())),
        };
        Ok((Session::issue(generation), approval))
    }

    /// Recheck on every request and during active work. Removing the device,
    /// invalidating its transport or restarting the agent ends this session.
    pub fn permits(&self, session: &Session, peer: &Peer) -> bool {
        self.connected(peer)
            && self
                .devices
                .get(&peer.node)
                .and_then(|device| device.active.as_ref())
                .is_some_and(|current| session.matches(peer, current))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_does_not_outlive_eight_hours_or_its_exact_service_binding() {
        let peer = Peer::verified(Uuid::from_u128(1), "test", "mac", 7, 10).unwrap();
        let active = Arc::new(peer.clone());
        let mut session = Session::issue(&active);
        let deadline = session.expires;
        assert!(session.matches(&peer, &active));
        assert_eq!(deadline, session.expires);
        assert!(deadline <= now() + Duration::from_secs(43_200));
        let restarted = Arc::new(peer.clone());
        assert!(!session.matches(&peer, &restarted));
        let other = Peer::verified(Uuid::from_u128(1), "test", "mac", 7, 11).unwrap();
        assert!(!session.matches(&other, &active));
        session.expires = now();
        assert!(!session.matches(&peer, &active));
    }
}
