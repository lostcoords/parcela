//! A separate foreground service. No daemon, project registry, personal
//! dashboard session or general-purpose web proxy lives on its Unix socket.
mod http;
mod login;
mod queue;
#[cfg(test)]
mod tests;
use super::{Github, Host, Login, Value, Viewer, app_inbox, reply};
use crate::state::private;
use anyhow::{Context, Result, ensure};
use http::{Request, Response};
use serde::Deserialize;
use serde_json::json;
use std::{
    io::Read,
    os::unix::net::UnixStream,
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Config {
    host: String,
    client_id: String,
    client_secret: String,
    capacity: usize,
    #[serde(default)]
    publish_links: bool,
}

impl Config {
    fn read(path: &Path) -> Result<Self> {
        ensure!(
            path.is_absolute(),
            "use an absolute viewer configuration path"
        );
        let file = private::credential(path)?;
        ensure!(
            file.metadata()?.len() <= 4096,
            "oversized viewer configuration"
        );
        let cfg: Self = serde_json::from_reader(file.take(4097))
            .map_err(|_| anyhow::anyhow!("invalid viewer configuration"))?;
        ensure!(
            crate::share::domain_name(&cfg.host).is_ok_and(|v| v == cfg.host)
                && cfg.host.len() <= 253
                && (1..=2).contains(&cfg.capacity)
                && !cfg.client_id.is_empty()
                && cfg
                    .client_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.')
                && !cfg.client_secret.is_empty(),
            "check viewer domain, GitHub App client credentials and capacity (1 or 2)"
        );
        Ok(cfg)
    }
}

struct Service {
    journal: std::path::PathBuf,
    config: Config,
    policy: Github,
    logins: Mutex<login::Logins>,
    queue: Mutex<queue::Queue>,
}

impl Service {
    fn handle(&self, r: &Request) -> Option<Response> {
        let c = &self.config;
        let gh = &self.policy;
        let (repo, _) = gh.pin()?;
        let route = |n| format!("/{repo}/pull/{n}");
        if r.method == "GET" {
            if let Some(query) = r.path.strip_prefix("/callback?") {
                let (input, n) = self.logins.lock().ok()?.exchange(query, &r.browser, c)?;
                let session = login::exchange(
                    input,
                    gh,
                    super::checks::TeamCheck {
                        dir: self.journal.clone(),
                        host: c.publish_links.then(|| c.host.clone()),
                    },
                )?;
                let mut logins = self.logins.lock().ok()?;
                logins.revoke(&r.session);
                let key = logins.finish(session)?;
                return Some(Response::redirect(
                    n.map(route).unwrap_or_else(|| "/".into()),
                    login::SESSION,
                    key,
                    900,
                ));
            }
            // Same unauthenticated shell for every slug and number. Never
            // put credentials, pin, PR metadata or configuration in HTML.
            let asset = match r.path.as_str() {
                "/viewer.js" => Some(("text/javascript", include_str!("team/viewer.js"))),
                "/viewer.css" => Some(("text/css", include_str!("team/viewer.css"))),
                "/" => Some(("text/html; charset=utf-8", include_str!("team/index.html"))),
                p if p.contains("/pull/") => {
                    Some(("text/html; charset=utf-8", include_str!("team/index.html")))
                }
                _ => None,
            };
            if let Some((mime, text)) = asset {
                return Some((200, mime, text.as_bytes().to_vec()).into());
            }
        } else if let Some(n) = r.path.strip_prefix("/login/") {
            let n = n.parse::<u64>().ok()?;
            let (url, browser) = self.logins.lock().ok()?.start(c, (n > 0).then_some(n))?;
            return Some(Response {
                cookie: Some((login::STATE, browser, 300)),
                redirect: None,
                reply: reply(200, json!({"url":url})),
            });
        } else if r.path == "/logout" {
            self.logins.lock().ok()?.revoke(&r.session);
            return Some(Response {
                cookie: Some((login::SESSION, String::new(), 0)),
                redirect: None,
                reply: reply(200, json!({})),
            });
        }
        let viewer = self.logins.lock().ok()?.get(&r.session)?;
        let Some((_, reviewer)) = login::access(gh, &viewer) else {
            self.logins.lock().ok()?.revoke(&r.session);
            return None;
        };
        let mut queue = self.queue.lock().ok()?;
        if !viewer.active() {
            return None;
        }
        if r.method == "GET" && r.path == "/api" {
            return Some(queue.list(&viewer, &r.session, reviewer, gh).into());
        }
        let (number, query) = r.path.strip_prefix("/api/")?.split_once('?')?;
        let number = number.parse().ok()?;
        let result = queue.action(queue::Action {
            number,
            method: &r.method,
            query: &format!("?{query}"),
            input: r.input.as_deref(),
            session: &r.session,
            viewer: &viewer,
            reviewer,
            policy: gh,
            capacity: c.capacity,
        });
        // A buffered frame may outlive approval. Check only when real pixels
        // are about to leave, never for a pending poll. Do network work
        // outside the queue lock, then recheck the exact run and viewer.
        if result.1 == "application/octet-stream" {
            let grant = queue.frame_grant(number, &r.session)?;
            drop(queue);
            let valid = grant.proof.valid(gh, &grant.owner);
            queue = self.queue.lock().ok()?;
            if !valid {
                queue.invalidate(number, grant.run);
                return Some(super::expired().into());
            }
            let current = queue.frame_grant(number, &r.session)?;
            if !viewer.active()
                || !grant.owner.active()
                || current.run != grant.run
                || current.observer != grant.observer
            {
                return None;
            }
        }
        Some(result.into())
    }

    fn respond(&self, mut stream: UnixStream) {
        let response = Request::read(&mut stream, &self.config.host)
            .ok()
            .and_then(|r| self.handle(&r))
            .unwrap_or_else(Response::denied);
        let _ = response.write(&mut stream);
    }
}

/// Run only through an explicit foreground command, under a dedicated UID.
pub fn reviews(state: &Path, config: &Path) -> Result<i32> {
    // SAFETY: geteuid has no arguments or memory preconditions.
    ensure!(
        unsafe { libc::geteuid() } != 0,
        "run the viewer as an unprivileged account"
    );
    let policy = Host::current()?.github;
    ensure!(
        policy.pin().is_some()
            && policy.inbox_file.is_some()
            && policy.token_file.is_none()
            && policy.review_image.is_some()
            && !policy.reviewers.is_empty()
            && !policy.preview_authors.is_empty(),
        "configure a pinned GitHub App inbox, reviewers, preview authors and review image in a dedicated account without a personal token"
    );
    let service = Arc::new(Service {
        journal: state.join("reviews/checks"),
        config: Config::read(config)?,
        policy,
        logins: Mutex::default(),
        queue: Mutex::default(),
    });
    private::directory(state)?;
    let dir = state.join("reviews");
    private::directory(&dir)?;
    let _lock = private::Lock::acquire(&dir.join("owner.lock"))?;
    ensure!(
        !service.config.publish_links || service.policy.checks_file.is_some(),
        "publishing viewer links requires an App checks file"
    );
    super::checks::reconcile(&service.journal, &service.policy)?;
    let socket = dir.join("viewer.sock");
    let (listener, _identity) = super::super::listen(&socket, &dir.join("socket.json"))?;
    listener.set_nonblocking(true)?;
    eprintln!("parcela: review viewer listening on {}", socket.display());
    let mut poll = None::<thread::JoinHandle<Option<Value>>>;
    let mut last = None::<Instant>;
    let mut checked = None::<Instant>;
    let mut clients = Vec::<thread::JoinHandle<()>>::new();
    loop {
        if checked.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            ensure!(
                Host::current()?.github == service.policy
                    && Config::read(config)? == service.config,
                "review policy changed, restart the viewer"
            );
            checked = Some(Instant::now());
        }
        if poll.as_ref().is_some_and(|h| h.is_finished()) {
            let listing = poll.take().unwrap().join().unwrap_or(None);
            if listing.is_none() {
                eprintln!("parcela: review inbox unavailable, withdrawing previews")
            }
            service.queue.lock().unwrap().refresh(listing);
        }
        if poll.is_none() && last.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
            let policy = service.policy.clone();
            poll = Some(
                thread::Builder::new()
                    .name("parcela-poll".into())
                    .spawn(move || app_inbox(&policy).ok())?,
            );
            last = Some(Instant::now());
        }
        service.logins.lock().unwrap().expire();
        service.queue.lock().unwrap().maintain();
        clients.retain(|t| !t.is_finished());
        match listener.accept() {
            Ok((stream, _)) if clients.len() < 8 => {
                let s = service.clone();
                clients.push(
                    thread::Builder::new()
                        .name("parcela-viewer".into())
                        .spawn(move || s.respond(stream))?,
                );
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(100))
            }
            Err(e) => return Err(e).context("accept viewer connection"),
        }
    }
}
