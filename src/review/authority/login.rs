//! Public state goes to GitHub. The browser receives an independent random
//! cookie. Keep the PKCE verifier and opaque GitHub user handle in memory.
use super::{Authority, Browser, Exchange, GitHub, Key, Pin};
use crate::ingress::grant::unique_cookie;
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hyper::header::ORIGIN;
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;
use uuid::Uuid;
use zeroize::Zeroizing;

const BINDING: &str = "__Host-parcela-review-login";
const SESSION: &str = "__Host-parcela-review";
const LOGIN_TIME: Duration = Duration::from_secs(300);
#[cfg(feature = "private-ingress")]
pub(in crate::review) const CLEAR_BINDING: &str =
    "__Host-parcela-review-login=; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=0";
#[cfg(feature = "private-ingress")]
pub(in crate::review) const CLEAR_SESSION: &str =
    "__Host-parcela-review=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0";
const SESSION_TIME: Duration = Duration::from_secs(900);
const LIMIT: usize = 32;

pub struct Redirect {
    pub destination: String,
    pub set_cookie: String,
}

pub struct Login {
    pub session: Uuid,
    /// Saved by the server at login, never accepted as a redirect URL.
    pub pull: Option<u64>,
    #[cfg(feature = "private-ingress")]
    pub(in crate::review) digest: Key,
    pub set_cookie: String,
    pub expires_at: Duration,
    pub revocation: Revocation,
}

/// Give the trusted peer monitor a clone. It can revoke immediately even
/// while the GitHub worker is blocked. Dropping the service also revokes.
#[derive(Clone)]
pub struct Revocation(watch::Sender<bool>);

impl Revocation {
    pub(in crate::review) fn new() -> Self {
        Self(watch::channel(false).0)
    }

    pub fn revoke(&self) {
        self.0.send_replace(true);
    }

    pub fn ended(&self) -> bool {
        *self.0.borrow()
    }

    pub async fn revoked(&self) {
        let mut rx = self.0.subscribe();
        let _ = rx.wait_for(|ended| *ended).await;
    }
}

pub(super) struct Challenge {
    peer: Uuid,
    pull: Option<u64>,
    binding: Key,
    verifier: Zeroizing<String>,
    until: Duration,
}

pub(super) struct Session<U> {
    pub id: Uuid,
    pub user: U,
    pub actor: u64,
    pub offer: Option<Arc<Pin>>,
    pub until: Duration,
    pub revoked: Revocation,
    peer: Uuid,
}

impl<U> Session<U> {
    pub fn active(&self, now: Duration) -> bool {
        now < self.until && !self.revoked.ended()
    }
}

impl<U> Drop for Session<U> {
    fn drop(&mut self) {
        self.revoked.revoke();
    }
}

fn random() -> Result<String> {
    let mut bytes = [0; 32];
    rustls::crypto::aws_lc_rs::default_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("secure randomness unavailable"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn key(bytes: &[u8]) -> Key {
    Sha256::digest(bytes).into()
}

fn params(query: &str) -> Result<(Key, &str)> {
    ensure!(query.len() <= 256, "invalid GitHub callback");
    let (mut state, mut code) = (None, None);
    for parameter in query.split('&') {
        let (name, value) = parameter
            .split_once('=')
            .context("invalid GitHub parameter")?;
        ensure!(
            !value.is_empty()
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "invalid GitHub parameter"
        );
        match name {
            "state" if state.is_none() && value.len() == 43 => state = Some(key(value.as_bytes())),
            "code" if code.is_none() && value.len() <= 128 => code = Some(value),
            _ => anyhow::bail!("unexpected GitHub parameter"),
        }
    }
    Ok((
        state.context("missing OAuth state")?,
        code.context("missing GitHub code")?,
    ))
}

impl Browser<'_> {
    pub(in crate::review) fn session_key(self) -> Option<Key> {
        unique_cookie(self.headers, SESSION).map(key)
    }
}

impl<G: GitHub> Authority<G> {
    fn expire(&mut self, now: Duration) {
        self.challenges.retain(|_, challenge| now < challenge.until);
        self.sessions.retain(|_, session| session.active(now));
    }

    /// Discard expired server-side handles during idle service maintenance.
    pub fn prune(&mut self) -> Result<()> {
        self.expire((self.now)()?);
        Ok(())
    }

    pub fn expire_peer(&mut self, peer: Uuid) {
        self.challenges.retain(|_, c| c.peer != peer);
        self.sessions.retain(|_, s| s.peer != peer);
    }

    pub fn begin(&mut self, peer: Uuid) -> Result<Redirect> {
        self.begin_for(peer, None)
    }

    pub fn begin_for(&mut self, peer: Uuid, pull: Option<u64>) -> Result<Redirect> {
        ensure!(
            pull.is_none_or(super::github::safe_id),
            "invalid review number"
        );
        let now = (self.now)()?;
        self.expire(now);
        ensure!(
            !peer.is_nil() && self.challenges.len() < LIMIT && self.sessions.len() < LIMIT,
            "review login unavailable"
        );
        let state = random()?;
        let binding = random()?;
        let verifier = Zeroizing::new(random()?);
        let challenge = URL_SAFE_NO_PAD.encode(key(verifier.as_bytes()));
        let host = self.policy.control.replace(':', "%3A");
        let destination = format!(
            "https://github.com/login/oauth/authorize?client_id={}&redirect_uri=https%3A%2F%2F{host}%2Fgithub%2Fcallback&state={state}&code_challenge={challenge}&code_challenge_method=S256",
            self.policy.client_id
        );
        self.challenges.insert(
            key(state.as_bytes()),
            Challenge {
                peer,
                pull,
                binding: key(binding.as_bytes()),
                verifier,
                until: now + LOGIN_TIME,
            },
        );
        Ok(Redirect {
            destination,
            set_cookie: format!(
                "{BINDING}={binding}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=300"
            ),
        })
    }

    /// The controller supplies the exact HTTPS URL on the reserved callback
    /// route, without normalization, fragment, forwarded authority or logging.
    pub fn callback(&mut self, browser: Browser<'_>, url: &str) -> Result<Login> {
        let now = (self.now)()?;
        self.expire(now);
        let (endpoint, query) = url.split_once('?').context("missing GitHub response")?;
        let callback = format!("https://{}/github/callback", self.policy.control);
        ensure!(endpoint == callback, "wrong review callback");
        let (state, code) = params(query)?;
        let challenge = self
            .challenges
            .remove(&state)
            .context("stale GitHub callback")?;
        ensure!(
            self.sessions.len() < LIMIT
                && challenge.peer == browser.peer
                && unique_cookie(browser.headers, BINDING).map(key) == Some(challenge.binding),
            "unbound GitHub callback"
        );
        let user = self
            .client
            .exchange(Exchange {
                client_id: &self.policy.client_id,
                repository_id: self.policy.repository,
                redirect_uri: &callback,
                code,
                code_verifier: &challenge.verifier,
            })
            .map_err(|_| anyhow::anyhow!("GitHub exchange failed"))?;
        let actor = self.check_access(&user)?.actor;
        ensure!((self.now)()? < challenge.until, "GitHub callback expired");
        let secret = random()?;
        let session = Uuid::new_v4();
        let expires_at = now + SESSION_TIME;
        let revocation = Revocation::new();
        self.sessions.insert(
            key(secret.as_bytes()),
            Session {
                id: session,
                user,
                actor,
                peer: browser.peer,
                offer: None,
                until: expires_at,
                revoked: revocation.clone(),
            },
        );
        Ok(Login {
            session,
            pull: challenge.pull,
            #[cfg(feature = "private-ingress")]
            digest: key(secret.as_bytes()),
            revocation,
            expires_at,
            set_cookie: format!(
                "{SESSION}={secret}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=900"
            ),
        })
    }

    /// Check a trusted control action without re-running GitHub approval.
    /// Stop must address the same browser session even when GitHub is down.
    pub fn control_session(&self, browser: Browser<'_>) -> Result<Uuid> {
        Ok(self.identify(browser, (self.now)()?)?.1)
    }

    /// A listing uses a different credential from a reviewer read. Revalidate
    /// membership before using it on behalf of a signed-in browser.
    pub fn authorize_inbox(&self, browser: Browser<'_>) -> Result<()> {
        let (key, _) = self.identify(browser, (self.now)()?)?;
        let session = &self.sessions[&key];
        self.check_access(&session.user)
            .and_then(|access| {
                ensure!(
                    access.actor == session.actor && session.active((self.now)()?),
                    "reviewer changed"
                );
                Ok(())
            })
            .inspect_err(|_| session.revoked.revoke())
    }

    pub(super) fn authenticate(&mut self, browser: Browser<'_>, now: Duration) -> Result<Key> {
        self.expire(now);
        Ok(self.identify(browser, now)?.0)
    }

    fn identify(&self, browser: Browser<'_>, now: Duration) -> Result<(Key, Uuid)> {
        let mut origins = browser.headers.get_all(ORIGIN).iter();
        let origin = format!("https://{}", self.policy.control);
        ensure!(
            origins
                .next()
                .is_some_and(|o| o.as_bytes() == origin.as_bytes())
                && origins.next().is_none(),
            "expected exact review origin"
        );
        let key = browser.session_key().context("missing review session")?;
        let session = self
            .sessions
            .get(&key)
            .filter(|s| s.peer == browser.peer && s.active(now))
            .context("unbound review session")?;
        Ok((key, session.id))
    }

    pub fn logout(&mut self, browser: Browser<'_>) -> Result<()> {
        let key = self.authenticate(browser, (self.now)()?)?;
        self.sessions.remove(&key);
        Ok(())
    }
}
