//! GitHub App browser login. Only a short, random cookie crosses into the
//! browser. The user token is memory-only and never becomes a dashboard grant.
use super::super::github;
use super::{Config, Github, Login, Value, Viewer};
use serde_json::json;
use std::{
    collections::HashMap,
    io::Write,
    net::Shutdown,
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::Command,
    sync::atomic::Ordering,
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

pub(super) const SESSION: &str = "__Host-parcela-review";
pub(super) const STATE: &str = "__Host-parcela-login";

fn nonce() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn oauth(input: Value) -> Option<Value> {
    let (mut writer, reader) = UnixStream::pair().ok()?;
    writer.write_all(input.to_string().as_bytes()).ok()?;
    writer.shutdown(Shutdown::Write).ok()?;
    let mut cmd = Command::new("/usr/bin/python3");
    cmd.env_clear()
        .current_dir("/")
        .args(["-IB", "-c", include_str!("oauth.py")]);
    let out = crate::process::capture_with_input(
        &mut cmd,
        Duration::from_secs(10),
        2048,
        OwnedFd::from(reader).into(),
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

struct Challenge {
    browser: String,
    verifier: String,
    number: Option<u64>,
    began: Instant,
}

#[derive(Default)]
pub(super) struct Logins {
    pending: HashMap<String, Challenge>,
    sessions: HashMap<String, Login>,
}

impl Logins {
    pub fn expire(&mut self) {
        self.pending
            .retain(|_, c| c.began.elapsed() < Duration::from_secs(300));
        self.sessions.retain(|_, v| v.active());
    }

    pub fn start(&mut self, conf: &Config, number: Option<u64>) -> Option<(String, String)> {
        self.expire();
        if self.pending.len() >= 32 {
            return None;
        }
        let state = nonce();
        let browser = nonce();
        let verifier = nonce();
        let pkce = oauth(json!({"verifier":verifier}))?;
        let hash = pkce["challenge"].as_str()?;
        let url = format!(
            "https://github.com/login/oauth/authorize?client_id={}&redirect_uri=https%3A%2F%2F{}%2Fcallback&state={state}&code_challenge={hash}&code_challenge_method=S256",
            conf.client_id, conf.host
        );
        self.pending.insert(
            state,
            Challenge {
                browser: browser.clone(),
                verifier,
                number,
                began: Instant::now(),
            },
        );
        Some((url, browser))
    }

    pub fn exchange(
        &mut self,
        query: &str,
        cookie: &str,
        conf: &Config,
    ) -> Option<(Value, Option<u64>)> {
        self.expire();
        let mut code = None;
        let mut state = None;
        for part in query.split('&') {
            let (k, v) = part.split_once('=')?;
            if v.is_empty() || v.len() > 128 || !v.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return None;
            }
            match k {
                "code" if code.is_none() => code = Some(v),
                "state" if state.is_none() => state = Some(v),
                _ => return None,
            }
        }
        let state = state?;
        if self.pending.get(state)?.browser != cookie {
            return None;
        }
        let c = self.pending.remove(state)?;
        Some((
            json!({"verifier": c.verifier,"code":code?, "client_id":conf.client_id,"client_secret":conf.client_secret, "redirect_uri":format!("https://{}/callback",conf.host)}),
            c.number,
        ))
    }

    pub fn finish(&mut self, user: Login) -> Option<String> {
        self.expire();
        if self.sessions.len() >= 32 {
            return None;
        }
        let key = nonce();
        self.sessions.insert(key.clone(), user);
        Some(key)
    }

    pub fn get(&self, key: &str) -> Option<Login> {
        self.sessions.get(key).filter(|v| v.active()).cloned()
    }
    pub fn revoke(&mut self, key: &str) {
        if let Some(v) = self.sessions.remove(key) {
            v.revoked.store(true, Ordering::Release)
        }
    }
}

pub(super) fn exchange(
    input: Value,
    policy: &Github,
    check: super::super::checks::TeamCheck,
) -> Option<Login> {
    let result = oauth(input)?;
    let secret = result["token"].as_str()?;
    if !secret.starts_with("ghu_")
        || secret.len() > 1024
        || secret.len() < 8
        || !secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    let mut user = Viewer {
        secret: secret.to_owned(),
        check: Some(check),
        actor: 0,
        revoked: false.into(),
        expires: SystemTime::now() + Duration::from_secs(900),
    };
    user.actor = access(policy, &user)?.0;
    Some(user.into())
}

/// Reconfirm actual repository permission even if the token can read public
/// metadata. Check the pinned numeric ID and reject identity changes.
pub(super) fn access(policy: &Github, user: &Viewer) -> Option<(u64, bool)> {
    let (slug, id) = policy.pin()?;
    let (owner, repo) = slug.split_once('/')?;
    let query = "query($owner:String!,$repo:String!){viewer{databaseId} repository(owner:$owner,name:$repo){databaseId nameWithOwner isPrivate viewerPermission}}";
    let bytes = github(
        policy,
        Some(user),
        &[
            "graphql",
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("repo={repo}"),
            "-f",
            &format!("query={query}"),
        ],
        16384,
    )
    .ok()?;
    let response: Value = serde_json::from_slice(&bytes).ok()?;
    membership(&response, user.actor, slug, id, policy)
}

fn membership(
    response: &Value,
    expected: u64,
    slug: &str,
    id: u64,
    policy: &Github,
) -> Option<(u64, bool)> {
    let repo = &response["data"]["repository"];
    let actor = response["data"]["viewer"]["databaseId"].as_u64()?;
    if actor == 0
        || (expected != 0 && actor != expected)
        || response.get("errors").is_some()
        || repo["databaseId"] != id
        || repo["isPrivate"] != true
        || !repo["nameWithOwner"].as_str()?.eq_ignore_ascii_case(slug)
    {
        return None;
    }
    let reviewer = match repo["viewerPermission"].as_str()? {
        "ADMIN" | "MAINTAIN" => policy.reviewers.iter().any(|id| id.get() == actor),
        "READ" | "TRIAGE" | "WRITE" => false,
        _ => return None,
    };
    Some((actor, reviewer))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn membership_is_pinned_to_repository_and_actor() {
        let cfg = Github {
            reviewers: vec![7.try_into().unwrap()],
            ..Default::default()
        };
        let mut res = json!({"data":{"viewer":{"databaseId":7},"repository":{"nameWithOwner":"Org/shop","isPrivate":true,"databaseId":1,"viewerPermission":"MAINTAIN"}}});
        let read = |v: &Value, a| membership(v, a, "org/shop", 1, &cfg);
        assert_eq!(read(&res, 7), Some((7, true)));
        assert_eq!(read(&res, 8), None);
        res["data"]["repository"]["viewerPermission"] = json!("READ");
        assert_eq!(read(&res, 7), Some((7, false)));
        res["data"]["repository"]["isPrivate"] = json!(false);
        assert_eq!(read(&res, 7), None);
        res["data"]["repository"]["isPrivate"] = json!(true);
        res["data"]["repository"]["databaseId"] = json!(2);
        assert_eq!(read(&res, 7), None);
    }

    #[test]
    fn callback_is_one_time_and_browser_bound() {
        let mut auth = Logins::default();
        let cfg = Config {
            host: "review.example.org".into(),
            client_id: "Iv1.123".into(),
            client_secret: "fake".into(),
            capacity: 1,
            publish_links: false,
        };
        let (url, cookie) = auth.start(&cfg, Some(8)).unwrap();
        let state = url
            .split("&state=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        assert!(!url.contains("fake"));
        let query = format!("code=abc&state={state}");
        assert!(auth.exchange(&query, "other", &cfg).is_none());
        assert!(
            auth.exchange(&format!("{query}&code=other"), &cookie, &cfg)
                .is_none()
        );
        assert_eq!(auth.exchange(&query, &cookie, &cfg).unwrap().1, Some(8));
        assert!(auth.exchange(&query, &cookie, &cfg).is_none());
    }
}
