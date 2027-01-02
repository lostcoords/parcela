//! Browser authority lives only in this agent process. No ticket or session
//! appears in a URL path, the filesystem, a request log or an application.
use super::{Agent, confirmation::Pending, ipc, policy};
use anyhow::{Context, Result, bail, ensure};
use hyper::HeaderMap;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Mutex, time::Duration};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

const LOGIN_MS: u64 = 300_000;
const SESSION_MS: u64 = 8 * 60 * 60 * 1000;
const SESSION: &str = "__Host-parcela-session=";

fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn key(input: &str) -> Option<String> {
    if input.len() != 64 || !input.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(policy::digest(input.as_bytes()))
}

/// Only the local dashboard or its authenticated private channel can
/// construct a session. A submitted confirmation carries this request's
/// visitor, even when the review page used a different connection.
pub(super) enum Session {
    Local(String),
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    Private(String, super::remote::ActionSession),
}

impl Session {
    pub(super) fn id(&self) -> &str {
        match self {
            Self::Local(id) => id,
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            Self::Private(id, _) => id,
        }
    }

    pub(super) async fn recheck(&self) -> Result<()> {
        match self {
            Self::Local(id) => ensure!(!id.starts_with("device/"), "wrong_session"),
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            Self::Private(id, remote) => {
                ensure!(id.starts_with("device/"), "wrong_session");
                remote.recheck().await?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Authority {
    pending: HashMap<String, u64>,
    actions: HashMap<String, Pending>,
    sessions: HashMap<String, (u64, String)>,
}

#[derive(Default)]
pub(in crate::machine::account) struct Browser(Mutex<Authority>);

impl Authority {
    fn prune(&mut self, now: u64) {
        self.pending
            .retain(|_, issued| now >= *issued && now - *issued < LOGIN_MS);
        self.sessions
            .retain(|_, (issued, _)| now >= *issued && now - *issued < SESSION_MS);
        self.actions
            .retain(|_, p| p.stamp.fresh(now) && self.sessions.contains_key(p.stamp.session.id()));
    }
    fn ticket(&mut self, now: u64) -> Result<String> {
        self.prune(now);
        ensure!(
            self.pending.len() < 8,
            "too many pending logins, wait for an existing link to expire"
        );
        let ticket = token();
        self.pending
            .insert(key(&ticket).expect("generated ticket"), now);
        Ok(ticket)
    }
    fn exchange(&mut self, now: u64, ticket: &str, previous: Option<&str>) -> Option<String> {
        self.prune(now);
        self.pending.remove(&key(ticket)?)?;
        if let Some(id) = previous {
            self.sessions.remove(id);
        }
        if self
            .sessions
            .keys()
            .filter(|k| !k.starts_with("device/"))
            .count()
            >= 32
        {
            return None;
        }
        let session = token();
        self.sessions.insert(key(&session)?, (now, token()));
        Some(format!(
            "{SESSION}{session}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
            SESSION_MS / 1000
        ))
    }
    fn csrf(&mut self, now: u64, id: &str) -> Option<String> {
        self.prune(now);
        Some(self.sessions.get(id)?.1.clone())
    }
}

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub(super) fn private_key(secret: &str) -> Option<String> {
    Some(format!("device/{}", key(secret)?))
}

impl Browser {
    pub(super) fn ticket(&self) -> Result<String> {
        self.0.lock().expect("session lock").ticket(ipc::stamp()?)
    }

    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    pub(super) fn private_session(&self, now: u64) -> Result<(String, String)> {
        let mut state = self.0.lock().expect("session lock");
        state.prune(now);
        ensure!(
            state
                .sessions
                .keys()
                .filter(|id| id.starts_with("device/"))
                .count()
                < 32,
            "too_many_sessions"
        );
        let secret = token();
        let id = private_key(&secret).expect("generated token");
        state.sessions.insert(id.clone(), (now, token()));
        Ok((secret, id))
    }

    /// The last check is synchronous so nothing can queue the operation
    /// again between this point and the commit. Never wait on the private
    /// channel with the session lock held.
    pub(super) fn check(&self, session: &Session) -> Result<u64> {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        if let Session::Private(id, remote) = session {
            return remote.permitted(id, || self.check_id(id));
        }
        self.check_id(session.id())
    }

    /// Private device actions already hold their credentials lock. They
    /// check profile approval separately before checking this browser ID.
    pub(super) fn check_id(&self, id: &str) -> Result<u64> {
        let mut a = self.0.lock().expect("session lock");
        let now = ipc::stamp()?;
        a.prune(now);
        ensure!(a.sessions.contains_key(id), "session expired");
        Ok(now)
    }

    pub(super) fn offer(&self, pending: Pending) -> Result<String> {
        let mut a = self.0.lock().expect("session lock");
        a.prune(ipc::stamp()?);
        ensure!(
            a.sessions.contains_key(pending.stamp.session.id()),
            "session expired"
        );
        ensure!(
            a.actions.len() < 192,
            "too many pending confirmations, wait for an older one to expire"
        );
        let secret = token();
        a.actions
            .insert(key(&secret).expect("generated approval"), pending);
        Ok(secret)
    }
    pub(super) fn consume(
        &self,
        session: Session,
        workspace: Uuid,
        action: &str,
        approval: &str,
    ) -> Result<Pending> {
        let mut a = self.0.lock().expect("session lock");
        a.prune(ipc::stamp()?);
        let k = key(approval).context("invalid approval")?;
        let pending = a
            .actions
            .get(&k)
            .context("confirmation expired or already used, review again")?;
        ensure!(
            pending.stamp.session.id() == session.id()
                && pending.stamp.workspace() == workspace
                && pending.command.name() == action,
            "confirmation does not match this action"
        );
        let mut pending = a.actions.remove(&k).expect("checked");
        pending.stamp.session = session;
        Ok(pending)
    }
    pub(super) fn exchange(
        &self,
        now: u64,
        ticket: &str,
        previous: Option<&str>,
    ) -> Option<String> {
        self.0.lock().ok()?.exchange(now, ticket, previous)
    }
    pub(super) fn csrf(&self, now: u64, id: &str) -> Option<String> {
        self.0.lock().ok()?.csrf(now, id)
    }
    pub(super) fn logout(&self, id: &str) -> String {
        let mut a = self.0.lock().expect("session lock");
        a.sessions.remove(id);
        a.actions.retain(|_, p| p.stamp.session.id() != id);
        format!("{SESSION}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")
    }
}

pub(super) fn cookie(headers: &HeaderMap) -> Option<String> {
    // The edge forwards only our reserved session pair. Refuse ambiguity
    // including H2 cookie fields merged by an HTTP/1 intermediary.
    let value = super::unique(headers, "cookie")?;
    key(value.strip_prefix(SESSION)?)
}

impl Agent {
    pub(super) fn origin(&self) -> Option<String> {
        let routes = self.routes.read().ok()?;
        if !ipc::fresh(routes.last_ack?) {
            return None;
        }
        Some(routes.dashboard.as_ref()?.url(self.port))
    }

    pub(super) fn main_port_origin(&self) -> Option<String> {
        if self.lan_port == self.port {
            return None;
        }
        let routes = self.routes.read().ok()?;
        Some(routes.dashboard.as_ref()?.url(self.lan_port))
    }

    pub(in crate::machine::account) async fn launch_dashboard(&self) -> Result<Value> {
        let Ok(origin) = timeout(Duration::from_secs(12), async {
            loop {
                if let Some(url) = self.origin() {
                    break url;
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        else {
            let reason = self
                .routes
                .read()
                .expect("routes")
                .error
                .clone()
                .unwrap_or_else(|| "certificate or edge unavailable".into());
            bail!("dashboard unavailable ({reason}), inspect parcela doctor");
        };
        let ticket = self.browser.ticket()?;
        Ok(json!({"launch":format!("{origin}/#login={ticket}"),"expires_in":LOGIN_MS/1000}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn login_is_single_use_account_scoped_expiring_and_memory_only() {
        let mut a = Authority::default();
        let mut b = Authority::default();
        let ticket = a.ticket(1).unwrap();
        assert!(b.exchange(2, &ticket, None).is_none());
        let cookie = a.exchange(3, &ticket, None).unwrap();
        assert!(a.exchange(3, &ticket, None).is_none());
        let id = key(cookie
            .strip_prefix(SESSION)
            .unwrap()
            .split(';')
            .next()
            .unwrap())
        .unwrap();
        assert!(b.csrf(4, &id).is_none());
        assert!(a.csrf(4, &id).is_some());
        assert!(a.csrf(3 + SESSION_MS, &id).is_none());
        let expired = a.ticket(5).unwrap();
        assert!(a.exchange(5 + LOGIN_MS, &expired, None).is_none());
        let ticket = a.ticket(55).unwrap();
        assert!(a.exchange(54, &ticket, None).is_none());
    }
    #[test]
    fn ambiguous_session_is_denied() {
        let mut headers = HeaderMap::new();
        let pair = format!("{SESSION}{}", token());
        headers.append("cookie", pair.parse().unwrap());
        assert!(cookie(&headers).is_some());
        headers.append("cookie", pair.parse().unwrap());
        assert!(cookie(&headers).is_none());
        headers.insert("cookie", format!("{pair}; {pair}").parse().unwrap());
        assert!(cookie(&headers).is_none());
    }
}
