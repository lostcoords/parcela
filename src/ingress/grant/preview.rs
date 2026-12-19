//! A private launch has exactly one bootstrap. The review service owns the
//! live authorization and the guest. The edge knows neither GitHub credentials
//! nor a source URL. An app response can never opt into this handoff.
#[cfg(test)]
mod tests;

use super::{COOKIE, Deadline, Grant, Grants, cookie};
use crate::ingress::{
    Access, Backend, Claim, Lease, Publication,
    forward::{self, Connection, Payload, Reply},
    lease::Route,
    policy,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use http_body_util::{BodyExt, Full};
use hyper::{
    HeaderMap, Method, Request, StatusCode,
    body::Bytes,
    header::{self, HeaderValue},
};
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};
use tokio::time::timeout;
use uuid::Uuid;

pub const PATH: &str = "/_parcela/admit";
const CHECK: Duration = Duration::from_secs(20);
const TICKET: Duration = Duration::from_secs(60);
const GUEST: Duration = Duration::from_secs(300);

mod sealed {
    pub trait Guest {}
}

/// Only the private guest bridge can supply a preview backend. An ordinary
/// development listener must never substitute for an approved guest.
pub trait Guest: Backend + sealed::Guest {
    fn launch_id(&self) -> Uuid;
}

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
impl sealed::Guest for crate::review::channel::ReviewChannel {}
#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
impl Guest for crate::review::channel::ReviewChannel {
    fn launch_id(&self) -> Uuid {
        self.launch()
    }
}

#[cfg(all(
    feature = "private-ingress",
    target_os = "linux",
    target_arch = "x86_64"
))]
impl sealed::Guest for crate::review::control::GuestBackend {}
#[cfg(all(
    feature = "private-ingress",
    target_os = "linux",
    target_arch = "x86_64"
))]
impl Guest for crate::review::control::GuestBackend {
    fn launch_id(&self) -> Uuid {
        self.run()
    }
}

/// Create immediately before boot. The absolute clock cannot slide with
/// polling, a delayed attachment or a subsequent authorization check.
pub struct Launch {
    id: Uuid,
    session: Uuid,
    // Matching run and session IDs alone cannot transfer a check from a
    // loopback fixture or an earlier listener into this reservation.
    binding: Uuid,
    target: Target,
    end: Deadline,
    checks: u64,
}

enum Target {
    Fixture(u16),
    #[cfg(feature = "private-ingress")]
    Private(crate::ingress::tailnet::PrivateClaim),
}

/// The review service starts its clock *before* contacting the provider.
/// Late or out-of-order checks cannot revive the previous lease.
pub struct Check {
    launch: Uuid,
    session: Uuid,
    binding: Uuid,
    sequence: u64,
    until: Deadline,
}

impl Check {
    /// Cap a positive result at the review service's absolute boot-clock
    /// deadline, including any shorter remaining control session lifetime.
    pub fn cap_at(mut self, boot_deadline: Duration) -> Self {
        self.until = self.until.cap_at(boot_deadline);
        self
    }
}

impl Launch {
    /// An isolated loopback proof. This cannot publish a private reservation.
    pub fn local_fixture(id: Uuid, session: Uuid, port: u16) -> Result<Self> {
        ensure!(
            !id.is_nil() && !session.is_nil() && port >= 1024,
            "invalid fixture"
        );
        Self::new(id, session, Target::Fixture(port))
    }

    #[cfg(feature = "private-ingress")]
    pub(in crate::ingress) fn private(
        session: Uuid,
        claim: crate::ingress::tailnet::PrivateClaim,
    ) -> Result<Self> {
        Self::new(claim.claim.id, session, Target::Private(claim))
    }

    fn new(id: Uuid, session: Uuid, target: Target) -> Result<Self> {
        Ok(Self {
            id,
            session,
            binding: Uuid::new_v4(),
            target,
            end: Deadline::after(GUEST)?,
            checks: 0,
        })
    }

    pub fn name(&self) -> String {
        match &self.target {
            Target::Fixture(_) => format!("pr-{}.localhost", self.id.simple()),
            #[cfg(feature = "private-ingress")]
            Target::Private(private) => private.claim.name.clone(),
        }
    }

    pub fn start_check(&mut self) -> Result<Check> {
        self.checks = self
            .checks
            .checked_add(1)
            .context("check sequence exhausted")?;
        Ok(Check {
            launch: self.id,
            session: self.session,
            binding: self.binding,
            sequence: self.checks,
            until: Deadline::after(CHECK)?.capped(self.end),
        })
    }

    fn accepted(&self, check: Check) -> Result<Deadline> {
        ensure!(
            check.launch == self.id
                && check.session == self.session
                && check.binding == self.binding
                && check.sequence == self.checks
                && check.until.live(),
            "stale review decision"
        );
        Ok(check.until.capped(self.end))
    }

    /// Consume the launch, a current successful check and a never-used
    /// reservation together. The caller delivers the ticket only in a form
    /// on the trusted site, never in a URL or to the VM.
    pub fn ready(
        self,
        claim: &Claim,
        backend: Arc<impl Guest>,
        verified: Check,
    ) -> Result<(Preview, Ticket)> {
        ensure!(
            matches!(self.target, Target::Fixture(_))
                && claim.purpose.is_none()
                && claim.id == self.id
                && claim.name == self.name(),
            "wrong review reservation"
        );
        self.publish(claim, backend, verified)
    }

    /// The private reservation stays inside the launch. Neither an app nor
    /// the review controller can substitute a backend or a different name.
    #[cfg(feature = "private-ingress")]
    pub fn ready_private(
        self,
        backend: Arc<impl Guest>,
        verified: Check,
    ) -> Result<(Preview, Ticket)> {
        let Target::Private(private) = &self.target else {
            anyhow::bail!("expected a private launch");
        };
        let claim = private.claim.clone();
        self.publish(&claim, backend, verified)
    }

    fn publish(
        self,
        claim: &Claim,
        backend: Arc<impl Guest>,
        verified: Check,
    ) -> Result<(Preview, Ticket)> {
        ensure!(backend.launch_id() == self.id, "wrong review guest");
        let until = self.accepted(verified)?;
        let (peer, control) = match &self.target {
            Target::Fixture(port) => (
                "127.0.0.1".into(),
                format!("https://review.localhost:{port}"),
            ),
            #[cfg(feature = "private-ingress")]
            Target::Private(private) => private.admission()?,
        };
        let lease = claim.bind(
            Publication {
                run: 1,
                revision: 1,
            },
            backend,
            Access::Paired,
        )?;
        let ticket = Ticket(super::pairing::token());
        let admission = Arc::new(Admission {
            peer,
            control,
            end: self.end,
            exchange: Mutex::new(Exchange::Fresh {
                digest: Sha256::digest(ticket.0.as_bytes()).into(),
                until: Deadline::after(TICKET)?.capped(self.end),
            }),
        });
        let grants = lease.live_grants()?;
        ensure!(
            grants.preview.set(Arc::downgrade(&admission)).is_ok() && lease.renew_through(until),
            "preview closed"
        );
        Ok((
            Preview {
                lease,
                launch: self,
                until,
                admission,
            },
            ticket,
        ))
    }
}

/// No Debug, Serialize or Clone. Only the trusted form builder needs this.
pub struct Ticket(String);
impl Ticket {
    pub fn into_form_value(self) -> String {
        self.0
    }
}

#[must_use = "dropping the review owner closes the preview"]
pub struct Preview {
    lease: Lease,
    launch: Launch,
    until: Deadline,
    admission: Arc<Admission>,
}

impl Preview {
    pub fn start_check(&mut self) -> Result<Check> {
        self.launch.start_check()
    }

    /// Only after a positive review-service decision for the same launch.
    /// Drop or withdraw immediately on a negative decision.
    pub fn verified(&mut self, check: Check) -> Result<()> {
        ensure!(
            self.until.live() && self.handoff_active(),
            "authorization expired"
        );
        let until = self.launch.accepted(check)?;
        ensure!(self.lease.renew_through(until), "preview closed");
        self.until = until;
        Ok(())
    }

    fn handoff_active(&self) -> bool {
        match &*self.admission.exchange.lock().expect("admission") {
            Exchange::Fresh { until, .. } => until.live(),
            Exchange::Used { .. } => true,
        }
    }

    pub fn heartbeat(&self) -> bool {
        self.handoff_active() && self.lease.renew_through(self.until)
    }

    pub async fn withdraw(self) -> std::io::Result<()> {
        self.lease.withdraw().await
    }
}

pub(super) struct Admission {
    peer: String,
    control: String,
    end: Deadline,
    exchange: Mutex<Exchange>,
}

enum Exchange {
    Fresh { digest: [u8; 32], until: Deadline },
    Used { _grant: Grant },
}

fn exact(headers: &HeaderMap, name: &'static str, value: &str) -> bool {
    let mut fields = headers.get_all(name).iter();
    fields.next().is_some_and(|field| field == value) && fields.next().is_none()
}

impl Admission {
    fn eligible(&self, req: &Request<Payload>, peer: &str) -> bool {
        let h = req.headers();
        self.peer == peer
            && req.method() == Method::POST
            && req.uri().query().is_none()
            && req.uri().path() == PATH
            && !policy::websocket(req)
            && exact(h, "origin", &self.control)
            && exact(h, "sec-fetch-dest", "document")
            && exact(h, "sec-fetch-mode", "navigate")
            && exact(h, "sec-fetch-site", "cross-site")
            && exact(h, "content-type", "application/x-www-form-urlencoded")
            && exact(h, "content-length", "71")
            && !h.contains_key(header::TRANSFER_ENCODING)
            && !h.contains_key(header::EXPECT)
            && !h.contains_key(header::COOKIE)
            && !h.contains_key(header::AUTHORIZATION)
            && self.end.live()
            && matches!(*self.exchange.lock().expect("admission"), Exchange::Fresh {until, ..} if until.live())
    }

    fn redeem(&self, grants: &Grants, body: &[u8]) -> Result<Reply> {
        let token = body.strip_prefix(b"ticket=").context("invalid admission")?;
        ensure!(
            token.len() == 64 && token.iter().all(u8::is_ascii_hexdigit),
            "invalid ticket"
        );
        let digest: [u8; 32] = Sha256::digest(token).into();
        let mut exchange = self.exchange.lock().expect("admission");
        ensure!(
            matches!(&*exchange, Exchange::Fresh {digest:expected,until} if *expected==digest && until.live()),
            "invalid admission"
        );
        let secret = super::pairing::token();
        let grant = grants.issue(&self.peer, &secret, self.end)?;
        *exchange = Exchange::Used { _grant: grant };
        bootstrap(&secret, self.end.remaining())
    }
}

impl Grants {
    pub(in crate::ingress) async fn preview_request(
        &self,
        req: &mut Request<Payload>,
        conn: &Connection,
        route: &Route,
    ) -> Option<Reply> {
        let deny = || Some(forward::empty(StatusCode::FORBIDDEN));
        let Some(admission) = self.preview.get().and_then(Weak::upgrade) else {
            return deny();
        };
        if req.uri().path() != PATH {
            let write = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
            if write || policy::websocket(req) {
                let origin = if conn.port == 443 {
                    format!("https://{}", conn.name.as_str())
                } else {
                    format!("https://{}:{}", conn.name.as_str(), conn.port)
                };
                if !exact(req.headers(), "origin", &origin)
                    || (write && !exact(req.headers(), "sec-fetch-site", "same-origin"))
                {
                    return deny();
                }
            }
            if req.method() == Method::GET
                && exact(req.headers(), "sec-fetch-mode", "navigate")
                && exact(req.headers(), "sec-fetch-dest", "document")
                && self.check(req.headers(), &conn.identity).is_none()
            {
                let mut page = forward::empty(StatusCode::FORBIDDEN);
                let headers = page.headers_mut();
                headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/plain; charset=utf-8"),
                );
                headers.insert(
                    "x-content-type-options",
                    HeaderValue::from_static("nosniff"),
                );
                headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
                headers.insert(
                    "content-security-policy",
                    HeaderValue::from_static(
                        "default-src 'none'; frame-ancestors 'none'; base-uri 'none'",
                    ),
                );
                *page.body_mut()=Full::new(Bytes::from_static(b"This preview is private. Open the original review page to request a new launch."))
                    .map_err(|n|match n{}).boxed_unsync();
                return Some(page);
            }
            if cookie(req.headers(), COOKIE).is_err() {
                return deny();
            }
            return None;
        }
        // Neither a malformed exchange nor an already admitted session
        // can forward this exact path to the untrusted app.
        if !admission.eligible(req, &conn.identity) {
            return deny();
        }
        let Some(_quota) = conn.streams.take() else {
            return Some(forward::empty(StatusCode::TOO_MANY_REQUESTS));
        };
        let read = http_body_util::Limited::new(req.body_mut(), 71).collect();
        let Ok(Ok(body)) = timeout(Duration::from_secs(2), read).await else {
            return deny();
        };
        if body.trailers().is_some() || !route.active() {
            return deny();
        }
        let reply = admission.redeem(self, &body.to_bytes()).ok().or_else(deny);
        if !route.active() {
            return deny();
        }
        reply
    }
}

const GO: &str = "location.replace('/')";
static CSP: LazyLock<HeaderValue> = LazyLock::new(|| {
    let hash = STANDARD.encode(Sha256::digest(GO.as_bytes()));
    HeaderValue::from_str(&format!("default-src 'none'; script-src 'sha256-{hash}'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'")).expect("static bootstrap policy")
});

fn bootstrap(secret: &str, remaining: Duration) -> Result<Reply> {
    ensure!(remaining.as_secs() > 0, "preview expired");
    let mut reply = forward::empty(StatusCode::OK);
    let h = reply.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    h.insert(
        header::SET_COOKIE,
        format!(
            "{COOKIE}={secret}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
            remaining.as_secs()
        )
        .parse()?,
    );
    h.insert("content-security-policy", CSP.clone());
    h.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    let html = format!(
        "<!doctype html><title>Opening preview</title><script>{GO}</script><a href=/>Open preview</a>"
    );
    *reply.body_mut() = Full::new(Bytes::from(html))
        .map_err(|n| match n {})
        .boxed_unsync();
    Ok(reply)
}
