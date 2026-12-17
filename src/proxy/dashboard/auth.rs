//! Browser credentials are origin-bound. A cookie would be sent to another user's
//! proxy on a different port of the same hostname. No app gets a dashboard token.
use super::HOST;
use crate::{proxy::router::Router, state::private};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use uuid::Uuid;

const LOGIN: &str = "proxy/dashboard-login.json";
const LOCK: &str = "proxy/dashboard-login.lock";
const LOGIN_MS: u128 = 300_000;
const SESSION: Duration = Duration::from_secs(12 * 3600);

fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn hash(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

/// Each open has its own random ID. Bind its sibling links to the session's private
/// salt so copying one link grants neither API access nor access to another open.
pub(super) fn file_key(salt: &str, id: &str) -> String {
    Sha256::digest([hash(id), hash(salt)].concat())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Serialize, Deserialize)]
struct Login {
    digest: [u8; 32],
    proxy: String,
    issued_ms: u128,
}

/// A new invocation supersedes any unredeemed URL. Never print a session credential.
pub fn login_url(state: &Path, router: &Router) -> Result<String> {
    private::existing_directory(state)?;
    private::existing_directory(&state.join("proxy"))?;
    let ticket = secret();
    let _lock = private::Lock::wait(&state.join(LOCK))?;
    private::write_json(
        &state.join(LOGIN),
        &Login {
            digest: hash(&ticket),
            proxy: router.token.clone(),
            issued_ms: crate::proxy::opens::now_unix_ms(),
        },
    )?;
    Ok(format!("{}/_parcela/login#{ticket}", router.url(HOST)))
}

fn redeem(state: &Path, proxy: &str, ticket: &str) -> Result<bool> {
    let path = state.join(LOGIN);
    let _lock = private::Lock::wait(&state.join(LOCK))?;
    let Ok(login) = private::read_json::<Login>(&path) else {
        return Ok(false);
    };
    let now = crate::proxy::opens::now_unix_ms();
    if login.proxy != proxy
        || login.digest != hash(ticket)
        || !matches!(now.checked_sub(login.issued_ms), Some(age) if age < LOGIN_MS)
    {
        return Ok(false);
    }
    std::fs::remove_file(path)?;
    Ok(true)
}

struct Grant {
    digest: [u8; 32],
    authority: String,
    expires: Instant,
}

impl Grant {
    fn new(token: &str, authority: &str, ttl: Duration) -> Self {
        Self {
            digest: hash(token),
            authority: authority.to_owned(),
            expires: Instant::now() + ttl,
        }
    }
    fn matches(&self, token: &str, authority: &str) -> bool {
        self.authority == authority && self.expires > Instant::now() && self.digest == hash(token)
    }
}

struct Session {
    grant: Grant,
    environment: Option<String>,
    // A page opened in a new tab and its sibling assets cannot set an HTTP header.
    // Give them a separate capability which cannot authorize APIs or other hosts.
    files: String,
}

/// Only the dashboard listener thread accesses these. Restarting the proxy revokes all grants.
pub(super) struct Sessions {
    proxy: String,
    pending: Vec<Grant>,
    sessions: Vec<Session>,
}

impl Sessions {
    pub(super) fn new(proxy: String) -> Self {
        Self {
            proxy,
            pending: Vec::new(),
            sessions: Vec::new(),
        }
    }

    pub(super) fn dashboard_active(&self, key: &str) -> bool {
        self.sessions
            .iter()
            .any(|s| s.environment.is_none() && s.files == key && s.grant.expires > Instant::now())
    }

    pub(super) fn allow(&mut self, host: &str, front: super::FrontDoor) -> Option<String> {
        let labels = host.strip_suffix(".localhost")?;
        if host == HOST
            || host.len() > 253
            || !labels
                .split('.')
                .all(|label| crate::project::config::dns_label(label).is_ok())
        {
            return None;
        }
        let url = front.url(host);
        let ticket = secret();
        self.pending.retain(|p| p.expires > Instant::now());
        self.pending.push(Grant::new(
            &ticket,
            url.strip_prefix("https://")?,
            Duration::from_secs(60),
        ));
        Some(format!("{url}/_parcela/login#{ticket}"))
    }

    pub(super) fn exchange(
        &mut self,
        state: &Path,
        authority: &str,
        environment: Option<&str>,
        ticket: &str,
    ) -> Option<String> {
        if ticket.len() != 64 {
            return None;
        }
        if environment.is_some() {
            let index = self
                .pending
                .iter()
                .position(|p| p.matches(ticket, authority))?;
            self.pending.swap_remove(index);
        } else if !redeem(state, &self.proxy, ticket).ok()? {
            return None;
        }
        let token = secret();
        self.sessions.retain(|s| s.grant.expires > Instant::now());
        self.sessions.push(Session {
            grant: Grant::new(&token, authority, SESSION),
            environment: environment.map(str::to_owned),
            files: secret(),
        });
        Some(token)
    }

    pub(super) fn authorize(
        &self,
        authority: &str,
        environment: Option<&str>,
        token: &str,
        path: &str,
    ) -> Option<&str> {
        let file = path.strip_prefix("/_parcela/files/").and_then(|rest| {
            let (key, path) = rest.split_once('/')?;
            let (id, _) = path.split_once('/')?;
            Some((key, id))
        });
        let session = self.sessions.iter().find(|s| {
            s.environment.as_deref() == environment
                && match file {
                    Some((key, id)) => {
                        environment.is_some()
                            && s.grant.authority == authority
                            && s.grant.expires > Instant::now()
                            && hash(key) == hash(&file_key(&s.files, id))
                    }
                    None => !token.is_empty() && s.grant.matches(token, authority),
                }
        })?;
        Some(&session.files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::frontdoor::FrontDoor;

    #[test]
    fn one_time_links_are_private_latest_only_and_bound_to_one_proxy() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("private");
        private::directory(&state.join("proxy")).unwrap();
        let router = Router {
            token: "proxy".into(),
            front_door: FrontDoor::on(1443),
            version: "test".into(),
            protocol: crate::proxy::router::PROTOCOL,
        };
        let ticket = || {
            login_url(&state, &router)
                .unwrap()
                .split_once('#')
                .unwrap()
                .1
                .to_owned()
        };
        let stale = ticket();
        let fresh = ticket();
        assert!(
            !std::fs::read_to_string(state.join(LOGIN))
                .unwrap()
                .contains(&fresh)
        );
        assert!(!redeem(&state, "proxy", &stale).unwrap());
        assert!(!redeem(&state, "another proxy", &fresh).unwrap());
        assert!(redeem(&state, "proxy", &fresh).unwrap());
        assert!(!redeem(&state, "proxy", &fresh).unwrap());
        let expired = ticket();
        let mut login: Login = private::read_json(&state.join(LOGIN)).unwrap();
        login.issued_ms -= LOGIN_MS;
        private::write_json(&state.join(LOGIN), &login).unwrap();
        assert!(!redeem(&state, "proxy", &expired).unwrap());
    }

    #[test]
    fn app_grant_cannot_cross_hosts_ports_environments_or_reach_dashboard() {
        let mut sessions = Sessions::new("proxy".into());
        let front = FrontDoor::on(1443);
        for host in [
            HOST,
            "evil.example",
            "shop.localhost:9443",
            "shop.localhost/attack.localhost",
            "a@shop.localhost",
        ] {
            assert!(sessions.allow(host, front).is_none());
        }
        let host = "shop.localhost:1443";
        let env = Some("shop");
        let link = sessions.allow("shop.localhost", front).unwrap();
        let ticket = link.split_once('#').unwrap().1;
        let state = Path::new("/nonexistent");
        assert!(
            sessions
                .exchange(state, "other.localhost:1443", env, ticket)
                .is_none()
        );
        let token = sessions.exchange(state, host, env, ticket).unwrap();
        assert!(sessions.exchange(state, host, env, ticket).is_none());
        let path = "/_parcela/logs";
        let files = sessions.authorize(host, env, &token, path).unwrap();
        for (other, id) in [
            ("parcela-dashboard.localhost:1443", None),
            (host, Some("other")),
            ("shop.localhost:2443", env),
            ("other.localhost:1443", env),
        ] {
            assert!(sessions.authorize(other, id, &token, path).is_none());
        }
        let key = file_key(files, "id");
        let file = format!("/_parcela/files/{key}/id/page.html");
        assert!(
            sessions
                .authorize(host, env, "", &file.replace("/id/", "/other/"))
                .is_none()
        );
        assert!(sessions.authorize(host, env, "", &file).is_some());
        assert!(sessions.authorize(host, env, &key, path).is_none());
        sessions.sessions[0].grant.expires = Instant::now();
        assert!(sessions.authorize(host, env, "", &file).is_none());
        assert!(sessions.authorize(host, env, &token, path).is_none());
    }
}
