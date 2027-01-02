//! The owner holds one pairing capability for one publication. Unapproved
//! browsers can only request access and collect the result of that request.
//! The comparison code is public. It cannot be exchanged for a credential.
mod pages;
#[cfg(test)]
mod tests;

use super::{AppResponse, COOKIE, Deadline, Grant, Grants, cookie};
use crate::ingress::{
    Lease,
    forward::{self, Payload, Reply},
};
use anyhow::{Context, Result, ensure};
use hyper::{Method, Request, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::Duration,
};
use uuid::Uuid;

const OFFER: &str = "__Host-parcela-offer";
const REQUEST: &str = "/_parcela/request";
const ENTER: &str = "/_parcela/enter";
const REQUEST_TTL: Duration = Duration::from_secs(5 * 60);
const VISITOR_TTL: Duration = Duration::from_secs(3600);
/// Browsers keep a cookie for at most 400 days.
const REMEMBERED: Duration = Duration::from_secs(365 * 24 * 3600);
const MAX_VISITORS: usize = 128;

/// An approved browser. The edge keeps the digest, never the credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Known {
    pub peer: String,
    pub token: [u8; 32],
}

/// What outlives one publication of an app: the owner's own devices, and the
/// browsers the owner approved until they revoke them.
pub trait Guests: Send + Sync {
    /// The owner paired this device with their dashboard.
    fn own(&self, peer: &str) -> bool;
    fn known(&self) -> Result<Vec<Known>>;
    fn remember(&self, browser: &Known) -> Result<()>;
    fn forget(&self, browser: &Known) -> Result<()>;
}

/// The owner API exposes no cookie, cookie digest, path or request headers.
#[derive(Deserialize, Serialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum VisitorState {
    Requested,
    Approved,
    Active,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Visitor {
    pub id: Uuid,
    pub peer: String,
    /// A device paired with the owner's dashboard. It needs no approval.
    #[serde(default)]
    pub own: bool,
    pub code: Option<String>,
    pub state: VisitorState,
    pub request_expires_in: Option<u64>,
    pub access_expires_in: Option<u64>,
    pub last_app_response: Option<AppResponse>,
}

enum Phase {
    Offered,
    Requested(String),
    Approved(String),
    Active(Grant),
    /// The owner's device, admitted while it stays paired.
    Own(Grant),
}

struct Browser {
    proof: [u8; 32],
    peer: String,
    expires: Deadline,
    phase: Phase,
}

pub(super) struct Visitors {
    end: Option<Deadline>,
    guests: Option<Arc<dyn Guests>>,
    browsers: BTreeMap<Uuid, Browser>,
    attempts: Vec<(String, Deadline)>,
}

#[must_use = "dropping the owner withdraws the share and its browsers"]
pub struct Pairing {
    lease: Lease,
    visitors: Arc<Mutex<Visitors>>,
}

impl Lease {
    /// Public certificate material only, scoped to this exact active share.
    pub(crate) fn pair_lan(
        self,
        duration: Duration,
        anchor: &crate::ingress::issuer::Anchor,
    ) -> Result<Pairing> {
        let owner = self.pairing(duration)?;
        ensure!(
            owner.lease.live_grants()?.lan.set(anchor.clone()).is_ok(),
            "LAN trust already selected"
        );
        Ok(owner)
    }

    /// Consume the private publication. An owner may not mix manually
    /// issued grants with the visitor approval ceremony.
    pub fn pairing(self, duration: Duration) -> Result<Pairing> {
        ensure!(
            duration.as_secs() > 0 && duration <= Duration::from_secs(12 * 3600),
            "invalid share duration"
        );
        self.pairing_with_deadline(Some(Deadline::after(duration)?), None)
    }

    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    pub(crate) fn pair_until_stopped(self, guests: Arc<dyn Guests>) -> Result<Pairing> {
        let known = guests.known()?;
        let pairing = self.pairing_with_deadline(None, Some(guests))?;
        let grants = pairing.lease.live_grants()?.clone();
        let mut visitors = pairing.visitors.lock().expect("visitors");
        for browser in known.into_iter().take(MAX_VISITORS / 2) {
            let expires = Deadline::after(REMEMBERED)?;
            let grant = grants.issue_digest(&browser.peer, browser.token, expires)?;
            visitors.browsers.insert(
                Uuid::new_v4(),
                Browser {
                    proof: browser.token,
                    peer: browser.peer,
                    expires,
                    phase: Phase::Active(grant),
                },
            );
        }
        drop(visitors);
        Ok(pairing)
    }

    fn pairing_with_deadline(
        self,
        end: Option<Deadline>,
        guests: Option<Arc<dyn Guests>>,
    ) -> Result<Pairing> {
        let grants = self.live_grants()?;
        ensure!(
            grants.entries.lock().expect("grant table").is_empty(),
            "already granted"
        );
        let visitors = Arc::new(Mutex::new(Visitors {
            end,
            guests,
            browsers: BTreeMap::new(),
            attempts: Vec::new(),
        }));
        ensure!(
            grants.pairing.set(Arc::downgrade(&visitors)).is_ok(),
            "pairing already enabled"
        );
        Ok(Pairing {
            lease: self,
            visitors,
        })
    }
}

impl Pairing {
    fn current(&self) -> Result<MutexGuard<'_, Visitors>> {
        let mut visitors = self.visitors.lock().expect("visitors");
        self.lease.live_grants()?;
        visitors.refresh()?;
        Ok(visitors)
    }

    pub fn visitors(&self) -> Result<Vec<Visitor>> {
        let visitors = self.current()?;
        Ok(visitors
            .browsers
            .iter()
            .filter_map(|(&id, browser)| {
                let (state, code, last_app_response) = match &browser.phase {
                    Phase::Offered => return None,
                    Phase::Requested(code) => (VisitorState::Requested, Some(code.clone()), None),
                    Phase::Approved(code) => (VisitorState::Approved, Some(code.clone()), None),
                    Phase::Active(grant) | Phase::Own(grant) => {
                        (VisitorState::Active, None, grant.last_app_response())
                    }
                };
                Some(Visitor {
                    id,
                    peer: browser.peer.clone(),
                    own: matches!(browser.phase, Phase::Own(_)),
                    state,
                    code,
                    last_app_response,
                    request_expires_in: (state != VisitorState::Active)
                        .then(|| visitors.cap(browser.expires).remaining().as_secs()),
                    access_expires_in: if state == VisitorState::Active && visitors.guests.is_none()
                    {
                        Some(browser.expires.remaining().as_secs())
                    } else {
                        visitors.end.map(|end| end.remaining().as_secs())
                    },
                })
            })
            .collect())
    }

    /// Called by the authenticated owner after confirming the current
    /// share, endpoint, peer and code. Redemption still requires the browser.
    pub fn approve(&self, id: Uuid) -> Result<()> {
        let mut visitors = self.current()?;
        let browser = visitors.browsers.get_mut(&id).context("request expired")?;
        let Phase::Requested(code) = &browser.phase else {
            anyhow::bail!("request already decided")
        };
        browser.phase = Phase::Approved(code.clone());
        Ok(())
    }

    /// Remove the request under the lock. For an active grant, close
    /// admission and wait for the streams without holding that lock.
    pub async fn revoke(&self, id: Uuid) -> Result<()> {
        let browser = {
            let mut visitors = self.current()?;
            let browser = visitors.browsers.get(&id).context("unknown visitor")?;
            ensure!(!matches!(browser.phase, Phase::Own(_)), "own device");
            // Forget first, so a failure can't leave a browser that returns
            // at the next start after its owner saw it revoked.
            if let (Some(guests), Phase::Active(_)) = (&visitors.guests, &browser.phase) {
                guests.forget(&Known {
                    peer: browser.peer.clone(),
                    token: browser.proof,
                })?;
            }
            visitors.browsers.remove(&id).expect("known visitor")
        };
        if let Phase::Active(grant) = browser.phase {
            grant.revoke().await?;
        }
        Ok(())
    }

    pub(crate) fn live(&self) -> bool {
        self.current().is_ok()
    }

    pub fn renew(&self) -> bool {
        self.live() && self.lease.renew()
    }

    pub(crate) fn receipt(&self) -> crate::ingress::Drain {
        self.lease.receipt()
    }

    pub async fn withdraw(self) -> std::io::Result<()> {
        self.lease.withdraw().await
    }
}

pub(super) fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn code() -> String {
    let bits = Uuid::new_v4().as_u128() as u32;
    format!("{:04X}-{:04X}", bits >> 16, bits & 0xffff)
}

impl Visitors {
    fn cap(&self, deadline: Deadline) -> Deadline {
        self.end.map_or(deadline, |end| deadline.capped(end))
    }

    fn refresh(&mut self) -> Result<()> {
        ensure!(self.end.is_none_or(Deadline::live), "share expired");
        let guests = &self.guests;
        self.browsers.retain(|_, b| {
            b.expires.live()
                && (!matches!(b.phase, Phase::Own(_))
                    || guests.as_ref().is_some_and(|g| g.own(&b.peer)))
        });
        self.attempts.retain(|(_, expiry)| expiry.live());
        Ok(())
    }

    /// Any browser on the owner's own device. The cookie still keeps other
    /// sites from using its access.
    fn welcome(
        &mut self,
        grants: &Grants,
        req: &Request<Payload>,
        peer: &str,
        origin: &str,
    ) -> Result<Reply> {
        let own = |b: &Browser| b.peer == peer && matches!(b.phase, Phase::Own(_));
        if self.browsers.values().filter(|b| own(b)).count() >= 8 {
            // Cleared cookies leave unused grants behind. Keep the newest.
            let oldest = self
                .browsers
                .iter()
                .filter(|(_, b)| own(b))
                .min_by_key(|(_, b)| b.expires.remaining())
                .map(|(&id, _)| id);
            self.browsers.remove(&oldest.expect("counted"));
        }
        let access = token();
        let expires = Deadline::after(REMEMBERED)?;
        let grant = grants.issue(peer, &access, expires)?;
        self.browsers.insert(
            Uuid::new_v4(),
            Browser {
                proof: Sha256::digest(access.as_bytes()).into(),
                peer: peer.into(),
                expires,
                phase: Phase::Own(grant),
            },
        );
        let path = req.uri().path_and_query().map_or("/", |p| p.as_str());
        Ok(pages::enter(
            &access,
            expires.remaining(),
            &format!("{origin}{path}"),
        ))
    }

    fn offer(&mut self, peer: &str, lan: bool) -> Result<Reply> {
        // Bound both state and arrival rate, including abandoned offers.
        if self.browsers.len() >= MAX_VISITORS
            || self.attempts.len() >= 64
            || self.attempts.iter().filter(|(p, _)| p == peer).count() >= 6
        {
            return Ok(forward::empty(StatusCode::TOO_MANY_REQUESTS));
        }
        let secret = token();
        self.attempts
            .push((peer.into(), Deadline::after(Duration::from_secs(60))?));
        self.browsers.insert(
            Uuid::new_v4(),
            Browser {
                proof: Sha256::digest(secret.as_bytes()).into(),
                peer: peer.into(),
                expires: Deadline::after(Duration::from_secs(120))?,
                phase: Phase::Offered,
            },
        );
        Ok(pages::offer(Some(&secret), lan))
    }

    fn visit(
        &mut self,
        grants: &Grants,
        req: &Request<Payload>,
        peer: &str,
        origin: &str,
        proof: Option<&[u8]>,
    ) -> Result<Reply> {
        self.refresh()?;
        ensure!(
            !peer.is_empty() && peer.len() <= 256 && !peer.contains(char::is_control),
            "invalid peer"
        );
        let digest = proof.map(|bytes| <[u8; 32]>::from(Sha256::digest(bytes)));
        let found = self.browsers.iter().find_map(|(&id, b)| {
            (b.peer == peer
                && Some(b.proof) == digest
                && !matches!(b.phase, Phase::Active(_) | Phase::Own(_)))
            .then_some(id)
        });
        if req.method() == Method::GET && self.guests.as_ref().is_some_and(|g| g.own(peer)) {
            return self.welcome(grants, req, peer, origin);
        }
        let lan = grants.lan.get().is_some();
        if req.method() == Method::GET && (lan || !req.uri().path().starts_with("/_parcela/")) {
            if let Some(id) = found {
                return Ok(match &self.browsers[&id].phase {
                    Phase::Requested(code) | Phase::Approved(code) => pages::waiting(code),
                    Phase::Offered => pages::offer(None, lan),
                    Phase::Active(_) | Phase::Own(_) => unreachable!(),
                });
            }
            return self.offer(peer, lan);
        }
        ensure!(
            pages::same_origin_form(req, origin),
            "expected a same-origin form"
        );
        let Some(id) = found else {
            ensure!(
                matches!(req.uri().path(), REQUEST | ENTER),
                "unknown pairing path"
            );
            return Ok(pages::ended());
        };
        match (&self.browsers[&id].phase, req.uri().path()) {
            (Phase::Offered, REQUEST) => {
                let code = code();
                ensure!(!self.browsers.values().any(|b| matches!(&b.phase, Phase::Requested(c) | Phase::Approved(c) if c == &code)), "comparison code collision");
                let browser = self.browsers.get_mut(&id).expect("known visitor");
                browser.phase = Phase::Requested(code.clone());
                browser.expires = Deadline::after(REQUEST_TTL)?;
                Ok(pages::waiting(&code))
            }
            (Phase::Requested(code), ENTER) => Ok(pages::waiting(code)),
            (Phase::Approved(_), ENTER) => {
                let access = token();
                let expires = match self.end {
                    Some(end) => end,
                    None if self.guests.is_some() => Deadline::after(REMEMBERED)?,
                    None => Deadline::after(VISITOR_TTL)?,
                };
                let grant = grants.issue(peer, &access, expires)?;
                let proof = Sha256::digest(access.as_bytes()).into();
                if let Some(guests) = &self.guests {
                    guests.remember(&Known {
                        peer: peer.into(),
                        token: proof,
                    })?;
                }
                let browser = self.browsers.get_mut(&id).expect("known visitor");
                browser.phase = Phase::Active(grant);
                browser.proof = proof;
                browser.expires = expires;
                Ok(pages::enter(&access, expires.remaining(), "/"))
            }
            _ => anyhow::bail!("invalid visitor transition"),
        }
    }
}

impl Grants {
    pub(in crate::ingress) fn lan_app(&self) -> bool {
        self.lan.get().is_some()
    }
    pub(in crate::ingress) fn consent(
        &self,
        req: &Request<Payload>,
        peer: &str,
        name: &str,
        port: u16,
    ) -> Option<Reply> {
        let owner = self.pairing.get()?;
        if let Some(anchor) = self.lan.get()
            && name.ends_with(".local")
            && let Some(response) = pages::certificate(req, anchor)
        {
            return Some(response);
        }
        let denied = || Some(forward::empty(StatusCode::FORBIDDEN));
        let Ok(proof) = cookie(req.headers(), OFFER) else {
            return denied();
        };
        if cookie(req.headers(), COOKIE).is_err() {
            return denied();
        }
        if self.check(req.headers(), peer).is_some() {
            return None;
        }
        if !pages::navigation(req) {
            return denied();
        }
        let Some(visitors) = Weak::upgrade(owner) else {
            return denied();
        };
        let origin = if port == 443 {
            format!("https://{name}")
        } else {
            format!("https://{name}:{port}")
        };
        visitors
            .lock()
            .expect("visitors")
            .visit(self, req, peer, &origin, proof)
            .ok()
            .or_else(denied)
    }
}
