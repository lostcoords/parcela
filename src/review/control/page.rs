//! Server-rendered documents on the trusted control origin only. Executable
//! script and CSS bytes are constant. Neither the PR nor the provider supplies
//! a URL, a form destination or HTML.
mod readiness;
use super::{Execution, ExecutionIssue, Inbox, Phase, Ticket, session::ActiveRun};
use crate::{
    ingress::grant::preview::PATH,
    review::{
        authority::{Login, Offer, Redirect},
        boot_time,
        installation::Item,
    },
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hyper::{Response, StatusCode, body::Bytes, header};
use readiness::Readiness;
use sha2::{Digest, Sha256};
use std::fmt::Write;
use uuid::Uuid;

pub(super) type Reply = Response<Bytes>;
const CSS: &str = include_str!("style.css");
const RETURN: &str = "location.replace(document.getElementById('next').href)";
const POLL: &str = "setTimeout(()=>document.getElementById('progress').requestSubmit(),850)";
const HANDOFF: &str = "document.getElementById('open').requestSubmit()";
const LAUNCH: &str = "document.getElementById('confirm').addEventListener('submit',()=>{document.getElementById('after').hidden=false})";

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn hash(text: &str) -> String {
    STANDARD.encode(Sha256::digest(text.as_bytes()))
}

struct Document {
    title: &'static str,
    body: String,
    signed_in: bool,
    script: &'static str,
}
impl Document {
    fn new(title: &'static str, body: String, signed_in: bool) -> Self {
        Self {
            title,
            body,
            signed_in,
            script: "",
        }
    }
    fn script(mut self, script: &'static str) -> Self {
        self.script = script;
        self
    }
    fn send(self) -> Reply {
        self.render(StatusCode::OK, "'self'")
    }
    fn render(self, status: StatusCode, forms: &str) -> Reply {
        let (scripts, js) = if self.script.is_empty() {
            ("'none'".into(), String::new())
        } else {
            (
                format!("'sha256-{}'", hash(self.script)),
                format!("<script>{}</script>", self.script),
            )
        };
        let policy = format!(
            "default-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action {forms}; script-src {scripts}; style-src 'sha256-{}'",
            hash(CSS)
        );
        let logout = if self.signed_in {
            r#"<form method="post" action="/logout"><button class="text">Sign out</button></form>"#
        } else {
            ""
        };
        let title = self.title;
        let body = self.body;
        let document = format!(
            r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{title} · Parcela</title><style>{CSS}</style></head>
<body><header><a href="/">Parcela</a> Private reviews{logout}</header>
<main><h1>{title}</h1>{body}</main>
<footer>Previews are tied to this browser. Signing out stops any active preview.</footer>{js}</body></html>"#
        );
        Response::builder()
            .status(status)
            .header(header::CACHE_CONTROL, "private, no-store")
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header("content-security-policy", policy)
            .header("cross-origin-opener-policy", "same-origin")
            .header("cross-origin-resource-policy", "same-origin")
            .header("x-frame-options", "DENY")
            .header("x-content-type-options", "nosniff")
            .header("referrer-policy", "strict-origin")
            .body(Bytes::from(document))
            .expect("trusted response headers")
    }
}

pub(super) fn denied() -> Reply {
    Document::new("Review unavailable",r#"<p>The request expired or could not be verified.</p><a href="/">Return to private reviews</a>"#.into(),false)
        .render(StatusCode::FORBIDDEN,"'self'")
}

pub(super) fn token(issue: super::TokenIssue) -> Reply {
    let detail = match issue {
        super::TokenIssue::Issuance => "GitHub did not confirm whether it issued a token.",
        super::TokenIssue::Revocation => "GitHub did not confirm that it revoked the token.",
    };
    Document::new("Check GitHub access",format!(r#"<p>{detail} A read-only installation token may still be valid. Parcela discarded the result. Ask the operator to check the GitHub App installation.</p><a href="/">Private reviews</a>"#),true)
        .render(StatusCode::BAD_GATEWAY,"'self'")
}

pub(super) fn busy(signed_in: bool) -> Reply {
    Document::new(
        "Review service busy",
        r#"<p>Nothing was queued. Wait for the current request to finish, then try again.</p><a href="/">Private reviews</a>"#.into(),
        signed_in,
    )
    .render(StatusCode::CONFLICT, "'self'")
}

pub(super) fn login(redirect: Redirect) -> Reply {
    let mut reply = Document::new("Signing in", "<p>Continue to GitHub.</p>".into(), false)
        .render(StatusCode::SEE_OTHER, "'none'");
    let headers = reply.headers_mut();
    headers.insert(
        header::LOCATION,
        redirect.destination.parse().expect("fixed GitHub origin"),
    );
    headers.insert(
        header::SET_COOKIE,
        redirect.set_cookie.parse().expect("login cookie"),
    );
    reply
}

pub(super) fn callback(login: &Login, slug: &str) -> Reply {
    let path = login
        .pull
        .map_or_else(|| "/".into(), |n| format!("/{slug}/pull/{n}"));
    let mut reply=Document::new("Signed in",format!(r#"<p>Continue on this device to review the changes.</p><a id="next" href="{path}">Continue</a>"#),true)
        .script(RETURN).send();
    let headers = reply.headers_mut();
    headers.append(
        header::SET_COOKIE,
        login.set_cookie.parse().expect("session cookie"),
    );
    headers.append(
        header::SET_COOKIE,
        header::HeaderValue::from_static(crate::review::authority::CLEAR_BINDING),
    );
    reply
}
pub(super) fn logout() -> Reply {
    let mut reply=Document::new("Signed out",r#"<p>Your review session has ended. Close any preview tabs. Code already delivered can continue to run there.</p><a href="/">Sign in again</a>"#.into(),false).send();
    reply.headers_mut().append(
        header::SET_COOKIE,
        header::HeaderValue::from_static(crate::review::authority::CLEAR_SESSION),
    );
    reply
}

fn operation(id: Uuid) -> String {
    format!(r#"<input type="hidden" name="operation" value="{id}">"#)
}
fn stop(id: Uuid) -> String {
    format!(
        r#"<form method="post" action="/stop">{}<button class="stop">Stop preview</button></form>"#,
        operation(id)
    )
}
fn resume(id: Uuid) -> String {
    format!(
        r#"<form method="post" action="/progress" target="_blank" rel="noopener">{}<button>View preview</button></form>"#,
        operation(id)
    )
}

fn check_progress(id: Uuid) -> String {
    format!(
        r#"<form method="post" action="/progress" id="progress">{}<button>Check again</button></form>"#,
        operation(id)
    )
}

fn inspect(pull: u64, label: &'static str) -> String {
    format!(
        r#"<form method="post" action="/inspect"><input type="hidden" name="pull" value="{pull}"><button>{label}</button></form>"#
    )
}

pub(super) fn slot_busy(pull: u64, checked: Option<(&str, Inbox)>) -> Reply {
    let mut body = format!(
        r#"<p class="warning">Nothing was queued. Try again later with a fresh approval check for #{pull}.</p>{}"#,
        inspect(pull, "Check approval again")
    );
    if let Some((head, inbox)) = checked {
        write!(
            body,
            "<h2>Approved on GitHub</h2><code>{head}</code>{}",
            Readiness::offer(true).render(inbox)
        )
        .unwrap();
    }
    Document::new("Guest slot busy", body, true).render(StatusCode::CONFLICT, "'self'")
}

const REFRESH: &str =
    r#"<form method="post" action="/inbox"><button class="text">Refresh inbox</button></form>"#;

pub(super) enum Preview {
    Listing(Option<ExecutionIssue>),
    Idle,
    Active(ActiveRun),
}

impl Preview {
    fn pull(&self) -> Option<u64> {
        match self {
            Self::Active(run) => Some(run.pull),
            _ => None,
        }
    }

    fn render(&self, body: &mut String, requested: Option<u64>) -> Readiness {
        match self {
            Self::Listing(issue) => {
                let guidance = match issue {
                    None => {
                        "Previews are disabled. Ask the operator whether this installation supports VM previews."
                    }
                    Some(ExecutionIssue::Budget) => {
                        "The guest slot could not be verified. Ask the operator to check the review budget."
                    }
                    Some(ExecutionIssue::Limits) => {
                        "VM resource limits could not be verified. Ask the operator to check the review service limits."
                    }
                    Some(ExecutionIssue::Image) => {
                        "The trusted guest image could not be verified. Ask the operator to check the image and manifest."
                    }
                    Some(ExecutionIssue::Runtime) => {
                        "The VM runtime is unavailable. Ask the operator to check the emulator and KVM access."
                    }
                };
                write!(body, "<p>Listing only. {guidance}</p>").unwrap();
                Readiness::LISTING
            }
            Self::Idle => Readiness::CONFIGURED,
            Self::Active(run) => {
                write!(
                    body,
                    r#"<section class="sandbox" aria-label="Review sandbox"><h2>Your preview · #{}</h2><code>{}</code>"#,
                    run.pull, run.head
                )
                .unwrap();
                if run.phase == Phase::Closing {
                    body.push_str("<p>Stopping the VM and checking cleanup.</p>");
                    body.push_str(&check_progress(run.id));
                } else {
                    write!(
                        body,
                        r#"<div class="actions">{}{}</div>"#,
                        resume(run.id),
                        stop(run.id)
                    )
                    .unwrap();
                    if let Some(n) = requested.filter(|n| *n != run.pull) {
                        write!(body, "<p>Stop this preview before reviewing #{n}.</p>").unwrap();
                    } else {
                        body.push_str("<p>Closing the app tab leaves the VM running. Return here to stop it.</p>");
                    }
                }
                body.push_str("</section>");
                Readiness::active(run.phase)
            }
        }
    }
}

pub(super) fn sign_in(pull: Option<u64>) -> Reply {
    let number = pull
        .map(|n| format!(r#"<input type="hidden" name="pull" value="{n}">"#))
        .unwrap_or_default();
    let body = format!(
        r#"<p>Sign in with GitHub to check your access. Signing in never starts a preview.</p>
<form method="post" action="/login">{number}<button>Sign in with GitHub</button></form>"#
    );
    Document::new("Private review", body, false).render(StatusCode::OK, "'self' https://github.com")
}

pub(super) fn home(slug: &str, pull: Option<u64>, inbox: Inbox, preview: Preview) -> Reply {
    let name = match preview.pull().or(pull) {
        Some(n) => format!("{slug} · #{n}"),
        None => slug.to_string(),
    };
    let mut body = format!(r#"<div class="tag">{name}</div>"#);
    let readiness = preview.render(&mut body, pull);
    if matches!(preview, Preview::Idle) {
        if let Some(n) = pull {
            body.push_str("<p>Check your role, your independent GitHub approval of this revision and the guest slot. This step runs no code.</p>");
            body.push_str(&inspect(n, "Check approval"));
        } else {
            body.push_str("<p>Refresh the inbox to choose an open pull request.</p>");
        }
    }
    body.push_str(REFRESH);
    body.push_str(&readiness.render(inbox));
    Document::new("Private review", body, true).send()
}

pub(super) fn inbox(slug: &str, items: Vec<Item>, preview: Preview) -> Reply {
    let mut body = format!(
        r#"<div class="inbox"><div><div class="tag">{slug} · {} open</div>"#,
        items.len()
    );
    let readiness = preview.render(&mut body, None);
    let enabled = !matches!(preview, Preview::Listing(_));
    write!(
        body,
        r##"<div class="actions">{REFRESH}<a href="#readiness">Review readiness</a></div>"##
    )
    .unwrap();
    if items.is_empty() {
        body.push_str("<p>No open pull requests.</p>");
    }
    body.push_str("<ul>");
    for item in items {
        let current = preview.pull() == Some(item.number);
        let label = if item.draft {
            "Draft"
        } else if item.review.is_none() {
            "External source"
        } else if current {
            "Your preview"
        } else if !enabled {
            "Listing only"
        } else {
            "Approval not checked"
        };
        let title = escape(&item.title);
        let n = item.number;
        let github = escape(&item.github);
        write!(body,r#"<li><div><strong><bdi>{title}</bdi></strong><small><a href="{github}" rel="noreferrer" target="_blank">#{n} on GitHub</a> · {label}</small></div>"#).unwrap();
        if enabled && !current && item.review.is_some() {
            write!(body, r#"<a href="/{slug}/pull/{n}">Review</a>"#).unwrap();
        }
        body.push_str("</li>");
    }
    body.push_str("</ul></div>");
    body.push_str(&readiness.render(Inbox::Refreshed));
    body.push_str("</div>");
    Document::new("Pull requests", body, true).send()
}
pub(super) fn unapproved(slug: &str, pull: u64, inbox: Inbox) -> Reply {
    let body = format!(
        r#"<div class="tag">{slug} · #{pull}</div>
<p>Parcela could not verify your independent approval. Check that this pull request is open, ready for review and from this repository. Your latest GitHub review must approve the current commit. You cannot approve your own change.</p>
<div class="actions">{}<a href="https://github.com/{slug}/pull/{pull}" rel="noreferrer" target="_blank">View on GitHub</a></div>{}"#,
        inspect(pull, "Check approval again"),
        Readiness::unapproved().render(inbox)
    );
    Document::new("Approval unavailable", body, true).render(StatusCode::FORBIDDEN, "'self'")
}
pub(super) fn offer(offer: &Offer, vm: &Execution, inbox: Inbox) -> Reply {
    let d = &offer.details;
    let seconds = boot_time().map_or(0, |now| offer.expires_at.saturating_sub(now).as_secs());
    let life = vm.runtime.lifetime().as_secs();
    let mut body = format!(
        r#"<div class="tag">{} · #{}</div><h2>Approved on GitHub</h2>
<dl><dt>Head</dt><dd><code>{}</code></dd><dt>Base</dt><dd><bdi>{}</bdi><br><code>{}</code></dd>
<dt>Reviewer</dt><dd>GitHub user {} · Review {}</dd>
<dt>Source</dt><dd><code>{}</code> · Scope <code>{}</code></dd>
<dt>Offline recipe</dt><dd><code>{}</code></dd>
<dt>Manifest SHA-256</dt><dd><code>{}</code></dd>
<dt>Disposable VM</dt><dd>1 vCPU · 1 GiB RAM · Up to {life} seconds</dd></dl>"#,
        d.slug,
        d.pull,
        d.head,
        escape(&d.base_branch),
        d.base,
        d.actor,
        d.review_id,
        escape(vm.manifest.root()),
        escape(&d.inputs.scope),
        escape(vm.manifest.recipe()),
        d.inputs.image
    );
    let id = offer.operation;
    write!(body,r#"<aside><h2>The app’s scripts run in this browser</h2>They can make network requests from this device and send data elsewhere. The VM has no network adapter. Stopping it cannot erase data or code already delivered to your browser.</aside>
<form id="confirm" method="post" action="/confirm" target="_blank" rel="noopener">{}
<label><input type="checkbox" name="accept" value="yes" required>I trust this exact revision and agree to run its scripts in this browser with disposable data.</label>
<div class="actions"><button>Launch and open</button></div></form>
<p>Confirm within {seconds} seconds of this check. GitHub access is checked again before boot, before delivery and during use.</p>
<div id="after" hidden><h2>Preview controls</h2><p>Stop the VM here or return to <a href="/">Private reviews</a> in this browser. If your browser blocked the new tab, allow tabs for this site and choose Launch and open again. Use View preview to resume a launch or find its address.</p><div class="actions">{}{}</div></div>"#,operation(id),resume(id),stop(id)).unwrap();
    body.push_str(&Readiness::offer(false).render(inbox));
    Document::new("Review this revision", body, true)
        .script(LAUNCH)
        .send()
}

pub(super) fn progress(id: Uuid, pull: u64, phase: Phase) -> Reply {
    let (title,description)=match phase {
        Phase::Checking=>("Verifying approval","Checking the exact revision again with GitHub."),
        Phase::Preparing=>("Preparing the VM","Verifying private DNS, the certificate, image and approved source."),
        Phase::Booting=>("Starting the app","Waiting for the guest and checking your access before delivery."),
        Phase::Closing=>("Stopping the VM","Closing streams and verifying that the guest has exited."),
        Phase::Busy=>return busy(true),
        Phase::SlotBusy=>return slot_busy(pull, None),
        Phase::Token(issue)=>return token(issue),
        Phase::Running=>return denied(), // A running preview requires session-owned delivery state.
        Phase::Stopped=>return Document::new("Preview stopped",r#"<p>The guest is no longer running. Already delivered code can still run in open tabs.</p><a href="/">Private reviews</a>"#.into(),true).send(),
        Phase::Failed=>return Document::new("Preview unavailable",r#"<p>The checks failed or access ended. The slot stays reserved if cleanup could not be verified. No code runs on the host.</p><a href="/">Private reviews</a>"#.into(),true).send(),
        Phase::Offered=>return Document::new("Waiting for confirmation","<p>No VM has started. Allow new tabs for this site, then choose Launch and open in the original review tab.</p>".into(),true).send(),
    };
    let cancel = if phase == Phase::Closing {
        String::new()
    } else {
        stop(id)
    };
    Document::new(
        title,
        format!(
            r#"<p role="status">{description}</p><div class="actions">{}{cancel}</div>"#,
            check_progress(id)
        ),
        true,
    )
    .script(POLL)
    .send()
}

/// A link from this control site would be a cross-site navigation and
/// omit the preview's Strict cookie. Never redirect or repeat admission.
pub(super) fn address(id: Uuid, name: &str) -> Reply {
    Document::new(
        "Preview address",
        format!(
            r#"<p>If the preview opened earlier, enter this address in a new tab in the same browser profile.</p>
<code id="preview-address">https://{}/</code>
<p>The address alone grants no access. If the app never opened, stop the VM and start a fresh review.</p>{}"#,
            escape(name),
            stop(id)
        ),
        true,
    )
    .send()
}

pub(super) fn handoff(name: &str, ticket: Ticket) -> Reply {
    let action = format!("https://{name}{PATH}");
    let secret = ticket.as_str();
    let body = format!(
        r#"<p>Continue to the disposable app in this browser.</p>
<form method="post" action="{action}" id="open"><input type="hidden" name="ticket" value="{secret}"><button>Open preview</button></form>"#
    );
    Document::new("Preview ready", body, false)
        .script(HANDOFF)
        .render(StatusCode::OK, &action)
}
