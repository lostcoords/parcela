//! Public state goes to GitHub. The browser receives an independent random
//! cookie. Keep the PKCE verifier and opaque GitHub user handle in memory.
use super::{Action, Authority, Browser, Exchange, GitHub, Key, State};
use crate::ingress::grant::unique_cookie;
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hyper::header::ORIGIN;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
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
    // Take exactly once, retaining the slot until exchange completes so
    // pruning, peer loss and membership loss can invalidate a pending login.
    verifier: Option<Zeroizing<String>>,
    denied: BTreeSet<u64>,
    until: Duration,
}

pub(super) struct Session<U> {
    pub reviewer: Arc<Reviewer<U>>,
    pub action: Action,
}

pub(super) struct Reviewer<U> {
    pub id: Uuid,
    pub user: U,
    pub actor: u64,
    pub until: Duration,
    pub revoked: Revocation,
    peer: Uuid,
}

impl<U> Reviewer<U> {
    pub fn active(&self, now: Duration) -> bool {
        now < self.until && !self.revoked.ended()
    }
}

impl<U> Drop for Session<U> {
    fn drop(&mut self) {
        // A slow reader may retain credentials but never login authority.
        self.reviewer.revoked.revoke();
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

impl<U> State<U> {
    fn expire(&mut self, now: Duration) {
        self.challenges.retain(|_, challenge| now < challenge.until);
        self.sessions
            .retain(|_, session| session.reviewer.active(now));
    }

    pub(super) fn deny_callbacks(&mut self, actor: Option<u64>) {
        self.challenges.retain(|_, challenge| {
            if challenge.verifier.is_none() {
                let Some(actor) = actor else { return false };
                challenge.denied.insert(actor);
            }
            true
        });
    }
}

impl<G: GitHub> Authority<G> {
    /// Discard expired server-side handles during idle service maintenance.
    pub fn prune(&self) -> Result<()> {
        self.state().expire((self.now)()?);
        Ok(())
    }

    pub fn expire_peer(&self, peer: Uuid) {
        let mut state = self.state();
        state.challenges.retain(|_, c| c.peer != peer);
        state.sessions.retain(|_, s| s.reviewer.peer != peer);
    }

    pub fn begin(&self, peer: Uuid) -> Result<Redirect> {
        self.begin_for(peer, None)
    }

    pub fn begin_for(&self, peer: Uuid, pull: Option<u64>) -> Result<Redirect> {
        ensure!(
            pull.is_none_or(super::github::safe_id),
            "invalid review number"
        );
        let mut entries = self.state();
        let now = (self.now)()?;
        entries.expire(now);
        ensure!(
            !peer.is_nil() && entries.challenges.len() < LIMIT && entries.sessions.len() < LIMIT,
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
        entries.challenges.insert(
            key(state.as_bytes()),
            Challenge {
                peer,
                pull,
                binding: key(binding.as_bytes()),
                verifier: Some(verifier),
                denied: BTreeSet::new(),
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
    pub fn callback(&self, browser: Browser<'_>, url: &str) -> Result<Login> {
        let now = (self.now)()?;
        let (endpoint, query) = url.split_once('?').context("missing GitHub response")?;
        let callback = format!("https://{}/github/callback", self.policy.control);
        ensure!(endpoint == callback, "wrong review callback");
        let (state, code) = params(query)?;
        let verifier = {
            let mut entries = self.state();
            entries.expire(now);
            let available = entries.sessions.len() < LIMIT;
            let challenge = entries
                .challenges
                .get_mut(&state)
                .context("stale GitHub callback")?;
            let verifier = challenge.verifier.take().context("stale GitHub callback")?;
            if !available
                || challenge.peer != browser.peer
                || unique_cookie(browser.headers, BINDING).map(key) != Some(challenge.binding)
            {
                entries.challenges.remove(&state);
                anyhow::bail!("unbound GitHub callback")
            }
            verifier
        };
        let result = self
            .client
            .exchange(Exchange {
                client_id: &self.policy.client_id,
                repository_id: self.policy.repository,
                redirect_uri: &callback,
                code,
                code_verifier: &verifier,
            })
            .map_err(|_| anyhow::anyhow!("GitHub exchange failed"))
            .and_then(|user| {
                let current = (self.now)()?;
                ensure!(
                    self.state()
                        .challenges
                        .get(&state)
                        .is_some_and(|c| current < c.until),
                    "GitHub callback expired"
                );
                Ok((self.check_access(&user, None)?.actor, user))
            });

        let mut entries = self.state();
        let challenge = entries
            .challenges
            .remove(&state)
            .context("stale GitHub callback")?;
        let (actor, user) = result?;
        let current = (self.now)()?;
        entries.expire(current);
        ensure!(
            (now..challenge.until).contains(&current)
                && entries.sessions.len() < LIMIT
                && !challenge.denied.contains(&actor),
            "GitHub callback expired"
        );
        let secret = random()?;
        let session = Uuid::new_v4();
        let expires_at = now + SESSION_TIME;
        let revocation = Revocation::new();
        entries.sessions.insert(
            key(secret.as_bytes()),
            Session {
                reviewer: Arc::new(Reviewer {
                    id: session,
                    user,
                    actor,
                    peer: browser.peer,
                    until: expires_at,
                    revoked: revocation.clone(),
                }),
                action: Action::Idle,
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
        Ok(self
            .identify(&mut self.state(), browser, (self.now)()?)?
            .1
            .reviewer
            .id)
    }

    /// A listing uses a different credential from a reviewer read. Revalidate
    /// membership before using it on behalf of a signed-in browser.
    pub fn authorize_inbox(&self, browser: Browser<'_>) -> Result<()> {
        let reviewer = self
            .identify(&mut self.state(), browser, (self.now)()?)?
            .1
            .reviewer
            .clone();
        self.check_access(&reviewer.user, Some(super::ReadLimit::session(&reviewer)))
            .and_then(|access| {
                ensure!(
                    access.actor == reviewer.actor && reviewer.active((self.now)()?),
                    "reviewer changed"
                );
                Ok(())
            })
            .inspect_err(|_| reviewer.revoked.revoke())
    }

    pub(super) fn identify<'a>(
        &self,
        state: &'a mut State<G::User>,
        browser: Browser<'_>,
        now: Duration,
    ) -> Result<(Key, &'a mut Session<G::User>)> {
        state.expire(now);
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
        let session = state
            .sessions
            .get_mut(&key)
            .filter(|s| s.reviewer.peer == browser.peer && s.reviewer.active(now))
            .context("unbound review session")?;
        Ok((key, session))
    }

    pub fn logout(&self, browser: Browser<'_>) -> Result<()> {
        let mut state = self.state();
        let (key, _) = self.identify(&mut state, browser, (self.now)()?)?;
        state.sessions.remove(&key);
        Ok(())
    }
}
