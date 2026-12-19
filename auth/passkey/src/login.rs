//! Sign-in selects exactly one passkey by verified private peer.
use super::*;
use std::sync::Weak;
use webauthn_rs::prelude::{PasskeyAuthentication, PublicKeyCredential, RequestChallengeResponse};

const SESSION: Duration = Duration::from_secs(12 * 60 * 60);

pub(super) struct Assertion {
    pub(super) browser: Browser,
    state: PasskeyAuthentication,
}

/// Held server-side behind a separate random session cookie. Neither the
/// WebAuthn challenge cookie nor a local dashboard ticket is a session.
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
    pub fn begin_login(&mut self, peer: &Peer) -> Result<Challenge<RequestChallengeResponse>> {
        self.attempt(peer)?;
        let device = self.devices.get_mut(&peer.node).ok_or(Denied)?;
        require(device.record.user == peer.user)?;
        let (options, state) = self
            .verifier
            .start_passkey_authentication(std::slice::from_ref(&device.record.passkey))
            .map_err(|_| Denied)?;
        let (browser, challenge) = Browser::issue(peer, options);
        // A newer challenge supersedes the old one for this peer. Two
        // completions cannot race against an obsolete signature counter.
        device.challenge = Some(Assertion { browser, state });
        Ok(challenge)
    }

    /// Update the account-private counter and backup flags durably before
    /// accepting a login. The callback must recheck the protected binding
    /// and refuse a retired record, even when the counter did not change.
    /// Query live transport evidence on each call to current.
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
            .take_if(|a| a.browser.accepts(peer, cookie))
            .ok_or(Denied)?;
        let response: PublicKeyCredential = decode(body)?;
        require(
            response.type_ == "public-key"
                && response
                    .get_user_unique_id()
                    .is_none_or(|id| id == device.record.handle.as_bytes()),
        )?;
        exact_client(&response.response.client_data_json, &self.origin)?;
        let verified = self
            .verifier
            .finish_passkey_authentication(&response, &pending.state)
            .map_err(|_| Denied)?;
        require(verified.user_verified() && pending.browser.accepts(peer, cookie))?;
        let mut writing = false;
        let result = CommitGuard::run(
            &self.edge,
            peer,
            pending.browser.expires,
            &current,
            |guard| {
                device
                    .record
                    .passkey
                    .update_credential(&verified)
                    .ok_or(Denied)?;
                writing = true;
                commit(&device.record, guard)
            },
        );
        if result.is_err() && writing {
            // An uncertain binding or uncommitted counter also closes existing
            // sessions. Recover only from a reconciled pair of stores.
            self.devices.remove(&peer.node);
            return Err(Denied);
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
    fn login_does_not_outlive_twelve_hours_or_its_exact_agent_binding() {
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
