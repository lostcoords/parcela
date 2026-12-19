//! An owner-approved browser grant is subordinate to a single publication.
//! Store token digests only. Its revocation leaves other grants on the same
//! connection alone. Browser enrollment and issuing the cookie are separate.
use super::lifetime::{Lifetime, Owner};
use anyhow::{Result, ensure};
use hyper::HeaderMap;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

pub const COOKIE: &str = "__Host-parcela-access";

#[derive(Clone, Default)]
pub(super) struct Grants(Arc<Mutex<HashMap<[u8; 32], Entry>>>);

struct Entry {
    peer: String,
    lifetime: Lifetime,
}

#[must_use = "dropping a browser grant immediately revokes its streams"]
pub struct Grant(Owner);

impl Grant {
    pub async fn revoke(self) -> std::io::Result<()> {
        self.0.drain().await
    }
}

impl Grants {
    /// 'peer' is the verified private transport identity, never a header.
    /// Bind LAN grants to the visitor address. A peer change needs reapproval.
    pub fn approve(&self, peer: &str, token: &str, ttl: Duration) -> Result<Grant> {
        ensure!(
            !peer.is_empty() && !ttl.is_zero() && ttl <= Duration::from_secs(12 * 3600),
            "invalid grant scope"
        );
        ensure!(
            (32..=128).contains(&token.len())
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "invalid browser token"
        );
        let key = Sha256::digest(token.as_bytes()).into();
        let mut table = self.0.lock().expect("grant table");
        table.retain(|_, e| e.lifetime.live());
        ensure!(
            table.len() < 256 && !table.contains_key(&key),
            "grant limit or duplicate"
        );
        let (owner, lifetime) = Owner::start(ttl)?;
        table.insert(
            key,
            Entry {
                peer: peer.into(),
                lifetime,
            },
        );
        Ok(Grant(owner))
    }

    pub(super) fn check(&self, headers: &HeaderMap, peer: &str) -> Option<Lifetime> {
        let token = unique_cookie(headers, COOKIE)?;
        let key: [u8; 32] = Sha256::digest(token).into();
        let table = self.0.lock().expect("grant table");
        let entry = table.get(&key)?;
        (entry.peer == peer && entry.lifetime.live()).then(|| entry.lifetime.clone())
    }
}

/// Reject duplicates even when a browser split the Cookie fields across H2 headers.
pub fn unique_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a [u8]> {
    let mut token = None;
    for field in headers.get_all(hyper::header::COOKIE) {
        for pair in field
            .as_bytes()
            .split(|&b| b == b';')
            .map(<[u8]>::trim_ascii)
        {
            let mut parts = pair.splitn(2, |&b| b == b'=');
            let key = parts.next()?.trim_ascii();
            if key.eq_ignore_ascii_case(name.as_bytes()) {
                if key != name.as_bytes() || token.is_some() {
                    return None;
                }
                token = Some(parts.next()?);
            }
        }
    }
    token.filter(|v| !v.is_empty())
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
