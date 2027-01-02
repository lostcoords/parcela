//! An owner-approved browser grant is subordinate to a single publication.
//! Store token digests only. Its revocation leaves other grants on the same
//! connection alone. Browser enrollment and issuing the cookie are separate.
mod pairing;
pub mod preview;
use super::lifetime::{Deadline, Lifetime, Owner};
use anyhow::{Result, ensure};
use hyper::{HeaderMap, StatusCode};
pub use pairing::{Guests, Known, Pairing, Visitor, VisitorState};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};

pub const COOKIE: &str = "__Host-parcela-access";

#[derive(Clone, Default)]
pub(super) struct Grants {
    entries: Arc<Mutex<HashMap<[u8; 32], Entry>>>,
    pairing: Arc<OnceLock<Weak<Mutex<pairing::Visitors>>>>,
    preview: Arc<OnceLock<Weak<preview::Admission>>>,
    lan: Arc<OnceLock<super::issuer::Anchor>>,
}

struct Entry {
    peer: String,
    admission: Admission,
}

/// Only the final upstream status and the time its headers reached the edge.
/// This says nothing about delivery to a device or the reason for a rejection.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AppResponse {
    pub status: u16,
    pub at_unix: i64,
}

type LastResponse = Mutex<Option<AppResponse>>;

#[derive(Clone)]
pub(super) struct Admission {
    pub lifetime: Lifetime,
    // The grant owns the observation. Neither in-flight requests nor a stale
    // token digest in the table can retain it after the visitor leaves.
    response: Weak<LastResponse>,
}

impl Admission {
    pub fn observe(&self, status: StatusCode) {
        if !status.is_informational()
            && let Some(response) = self.response.upgrade()
        {
            let mut last = response.lock().expect("app response");
            *last = Some(AppResponse {
                status: status.as_u16(),
                at_unix: time::OffsetDateTime::now_utc().unix_timestamp(),
            });
        }
    }
}

#[must_use = "dropping a browser grant immediately revokes its streams"]
pub struct Grant {
    owner: Owner,
    response: Option<Arc<LastResponse>>,
}

impl Grant {
    fn last_app_response(&self) -> Option<AppResponse> {
        *self.response.as_ref()?.lock().expect("app response")
    }

    pub async fn revoke(self) -> std::io::Result<()> {
        drop(self.response);
        self.owner.drain().await
    }
}

impl Grants {
    pub(super) fn is_preview(&self) -> bool {
        self.preview.get().is_some()
    }

    /// 'peer' is the verified private transport identity, never a header.
    /// Bind LAN grants to the visitor address. A peer change needs reapproval.
    pub fn approve(&self, peer: &str, token: &str, ttl: Duration) -> Result<Grant> {
        ensure!(
            !peer.is_empty() && !ttl.is_zero() && ttl <= Duration::from_secs(12 * 3600),
            "invalid grant scope"
        );
        self.issue(peer, token, Deadline::after(ttl)?)
    }

    fn issue(&self, peer: &str, token: &str, until: Deadline) -> Result<Grant> {
        ensure!(
            (32..=128).contains(&token.len())
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "invalid browser token"
        );
        self.issue_digest(peer, Sha256::digest(token.as_bytes()).into(), until)
    }

    fn issue_digest(&self, peer: &str, key: [u8; 32], until: Deadline) -> Result<Grant> {
        let mut table = self.entries.lock().expect("grant table");
        table.retain(|_, e| e.admission.lifetime.live());
        ensure!(
            table.len() < 256 && !table.contains_key(&key),
            "grant limit or duplicate"
        );
        let (owner, lifetime) = Owner::until(until)?;
        // Only an explicitly paired app visitor has owner-visible diagnostics.
        let response = self
            .pairing
            .get()
            .map(|_| Arc::new(LastResponse::default()));
        let admission = Admission {
            lifetime,
            response: response.as_ref().map(Arc::downgrade).unwrap_or_default(),
        };
        table.insert(
            key,
            Entry {
                peer: peer.into(),
                admission,
            },
        );
        Ok(Grant { owner, response })
    }

    pub(super) fn check(&self, headers: &HeaderMap, peer: &str) -> Option<Admission> {
        let token = unique_cookie(headers, COOKIE)?;
        let key: [u8; 32] = Sha256::digest(token).into();
        let table = self.entries.lock().expect("grant table");
        let entry = table.get(&key)?;
        (entry.peer == peer && entry.admission.lifetime.live()).then(|| entry.admission.clone())
    }
}

/// Reject duplicates even when a browser split the Cookie fields across H2 headers.
pub fn unique_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a [u8]> {
    cookie(headers, name).ok().flatten()
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a [u8]>, ()> {
    let mut token = None;
    for field in headers.get_all(hyper::header::COOKIE) {
        for pair in field
            .as_bytes()
            .split(|&b| b == b';')
            .map(<[u8]>::trim_ascii)
        {
            let mut parts = pair.splitn(2, |&b| b == b'=');
            let key = parts.next().ok_or(())?.trim_ascii();
            if key.eq_ignore_ascii_case(name.as_bytes()) {
                if key != name.as_bytes() || token.is_some() {
                    return Err(());
                }
                token = Some(parts.next().filter(|v| !v.is_empty()).ok_or(())?);
            }
        }
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::header::COOKIE as COOKIE_HEADER;
    use tokio::time::advance;

    #[tokio::test(start_paused = true)]
    async fn browser_authority_expires_and_never_accepts_duplicate_or_wrong_peer() {
        let grants = Grants::default();
        let token = "a".repeat(32);
        let ttl = Duration::from_secs(15);
        let _grant = grants.approve("one", &token, ttl).unwrap();
        let pair = format!("{COOKIE}={token}");
        let mut headers = HeaderMap::new();
        headers.append(COOKIE_HEADER, format!("app=1; {pair}").parse().unwrap());
        assert!(grants.check(&headers, "one").is_some());
        assert!(grants.check(&headers, "two").is_none());
        assert!(Grants::default().check(&headers, "one").is_none());
        let mut duplicate = headers.clone();
        duplicate.append(COOKIE_HEADER, pair.parse().unwrap());
        assert!(grants.check(&duplicate, "one").is_none());
        advance(ttl).await;
        assert!(grants.check(&headers, "one").is_none());
    }
}
