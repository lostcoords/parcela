//! Owner-authorized browser inventory and controls, served by the proxy over a private Unix socket.
use crate::process::installed_executable as executable;
use crate::{environment::inventory, proxy::frontdoor::FrontDoor, state::private, state::sockets};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
use std::{
    io::{Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod auth;
mod environment;
mod pulls;
pub use pulls::app_inbox;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use pulls::team::reviews;
mod settings;
mod worktree;
pub use auth::login_url;

pub const HOST: &str = "parcela-dashboard.localhost";

#[derive(Default, Serialize)]
struct Snapshot {
    checked_at_unix_ms: Option<u128>,
    environments: Vec<Environment>,
    error: Option<String>,
    #[serde(skip)]
    rows: Vec<Value>,
}
#[derive(Serialize)]
struct Environment {
    id: Option<String>,
    project: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vcs: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_at_unix_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at_unix_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    git: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compare_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_exists: Option<bool>,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery: Option<String>,
    url: Option<String>,
    services: Vec<Service>,
    processes: Vec<Process>,
}
#[derive(Serialize)]
struct Service {
    name: String,
    url: String,
    state: String,
    published: bool,
    shared: Vec<String>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    access: std::collections::BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    routes: Vec<crate::share::status::Report>,
    #[serde(skip_serializing_if = "Option::is_none")]
    backend_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure: Option<CheckFailure>,
}
impl Service {
    fn from_row(row: &Value, name: &str, url: &Value) -> Option<Self> {
        let url = url.as_str().filter(|url| environment::origin(url))?;
        let endpoint = &row["live"]["endpoints"][name];
        // Service readiness is distinct from route publication. A sibling
        // can still be starting after this service is ready.
        let ready = endpoint["listener_owned"] == true && endpoint["http_ready"] == true;
        let state = match row["state"].as_str()? {
            "ready" | "starting" | "unhealthy" if ready => "ready",
            "ready" if endpoint.is_null() => "unknown",
            "ready" => "unhealthy",
            state => state,
        };
        let (shared, access) = environment::shared_urls(row, name);
        Some(Self {
            name: name.to_owned(),
            url: url.to_owned(),
            state: state.to_owned(),
            published: row["live"]["route_published"] == true
                && row["live"]["router_owned"] == true,
            shared,
            access,
            routes: endpoint["routes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| {
                    serde_json::from_value::<crate::share::status::Report>(r.clone()).ok()
                })
                .filter(|r| {
                    environment::origin(&format!("https://{}", r.authority))
                        && matches!(
                            r.transport.as_str(),
                            "lan_direct" | "lan_relay" | "serve" | "domain_http" | "domain_tls"
                        )
                        && matches!(r.approval.as_str(), "required" | "network")
                        && r.reachability == "unverified"
                        && matches!(r.state.as_str(), "unavailable" | "published")
                        && r.reason.as_deref().is_none_or(|code| {
                            matches!(
                                code,
                                "binding_changed"
                                    | "certificate_invalid"
                                    | "renewal_pending"
                                    | "port_in_use"
                                    | "lease_expired"
                                    | "mdns_conflict"
                                    | "publisher_failed"
                                    | "interface_missing"
                                    | "alias_conflict"
                                    | "relay_missing"
                                    | "listener_unavailable"
                                    | "publication_pending"
                                    | "route_conflict"
                            )
                        })
                })
                .collect(),
            backend_port: endpoint["backend_port"]
                .as_u64()
                .and_then(|n| n.try_into().ok()),
            failure: CheckFailure::for_service(row, name),
        })
    }
}

/// Only check categories, numeric status codes and times belong in the browser.
/// Health paths, error messages and response bodies may contain credentials.
#[derive(Serialize)]
struct CheckFailure {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_success_unix_ms: Option<u64>,
}
impl CheckFailure {
    fn for_service(row: &Value, name: &str) -> Option<Self> {
        let live = &row["live"];
        let endpoint = &live["endpoints"][name];
        let last_success_unix_ms = endpoint["last_success_unix_ms"].as_u64();
        // An owner withdraws its routes and returns to starting if a listener disappears.
        let retrying = row["state"] == "starting" && last_success_unix_ms.is_some();
        if row["state"] != "unhealthy" && !retrying {
            return None;
        }
        let kind = if endpoint["listener_owned"] == false {
            "listener"
        } else if endpoint["http_ready"] == false {
            "http"
        } else if retrying {
            return None;
        } else if live["router_owned"] == false {
            "proxy"
        } else if live["route_published"] == false {
            "route"
        } else {
            return None;
        };
        Some(Self {
            kind,
            status: endpoint["failed_http_status"]
                .as_u64()
                .and_then(|status| status.try_into().ok()),
            last_success_unix_ms,
        })
    }
}
#[derive(Serialize)]
struct Process {
    name: String,
    state: String,
    pid: Option<u64>,
}
impl Environment {
    fn from_row(row: &Value) -> Self {
        let string = |field: &Value| field.as_str().unwrap_or_default().to_owned();
        Self {
            id: environment::handle(row).map(str::to_owned),
            project: string(&row["workspace"]["project_id"]),
            name: string(&row["workspace"]["label"]),
            role: row["workspace"]["role"].as_str().map(str::to_owned),
            vcs: row["workspace"]["vcs"].as_str().map(str::to_owned),
            branch: row["git"]["branch"].as_str().map(str::to_owned),
            revision: row["git"]["head"]
                .as_str()
                .and_then(|sha| sha.get(..8))
                .map(str::to_owned),
            started_at_unix_ms: row["live"]["started_at_unix_ms"].as_u64(),
            expires_at_unix_ms: row["live"]["expires_at_unix_ms"].as_u64(),
            git: crate::project::discovery::git_label(row),
            compare_branch: row["git"]["head"]
                .as_str()
                .and_then(|_| row["git"]["branch"].as_str())
                .map(str::to_owned),
            source_exists: row["source_exists"].as_bool(),
            state: string(&row["state"]),
            recovery: row["recovery"].as_str().map(str::to_owned),
            url: row["url"]
                .as_str()
                .filter(|url| environment::origin(url))
                .map(str::to_owned),
            services: row["urls"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(name, url)| Service::from_row(row, name, url))
                .collect(),
            processes: row["processes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|process| Process {
                    name: string(&process["name"]),
                    state: string(&process["state"]),
                    pid: process["pid"].as_u64(),
                })
                .collect(),
        }
    }
}

#[derive(Default)]
struct Jobs {
    worktrees: worktree::Jobs,
    inbox: pulls::Inbox,
}

pub(crate) struct Server {
    stopped: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    socket: PathBuf,
    identity: private::Identity,
}
impl Server {
    pub(crate) fn start(state: &Path, router: &super::router::Router) -> Result<Self> {
        let front_door = router.front_door;
        let mut sessions = auth::Sessions::new(router.token.clone());
        let socket = sockets::dashboard(state)?;
        let (listener, identity) = listen(&socket, &state.join("proxy/dashboard-socket.json"))?;
        listener.set_nonblocking(true)?;
        let stopped = Arc::new(AtomicBool::new(false));
        let snapshot = Arc::new(Mutex::new(Snapshot::default()));
        let state = state.to_owned();
        let served_state = state.clone();
        let collecting = Arc::clone(&stopped);
        let collected = Arc::clone(&snapshot);
        // This thread never holds the proxy's registry, route locks or renewal loop.
        thread::Builder::new()
            .name("parcela-inventory".into())
            .spawn(move || {
                while !collecting.load(Ordering::Relaxed) {
                    let next = match inventory::collect(&state, None) {
                        Ok(inventory) => Snapshot {
                            checked_at_unix_ms: SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .ok()
                                .map(|time| time.as_millis()),
                            environments: inventory
                                .workspaces
                                .iter()
                                .chain(&inventory.unregistered)
                                .map(Environment::from_row)
                                .collect(),
                            error: None,
                            rows: inventory
                                .workspaces
                                .into_iter()
                                .chain(inventory.unregistered)
                                .collect(),
                        },
                        Err(error) => {
                            crate::paint::Paint::note(&format!(
                                "dashboard inventory unavailable: {error:#}"
                            ));
                            Snapshot {
                                error: Some(
                                    "Inventory unavailable. Check parcela status in a terminal."
                                        .into(),
                                ),
                                ..Snapshot::default()
                            }
                        }
                    };
                    if let Ok(mut snapshot) = collected.lock() {
                        *snapshot = next;
                    }
                    for _ in 0..20 {
                        if collecting.load(Ordering::Relaxed) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            })?;
        let serving = Arc::clone(&stopped);
        let actions = environment::Actions::default();
        let mut jobs = Jobs::default();
        let worker = thread::Builder::new()
            .name("parcela-dashboard".into())
            .spawn(move || {
                while !serving.load(Ordering::Relaxed) {
                    jobs.inbox.maintain(&sessions);
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            // BSD sockets inherit the listener's non-blocking mode, which would
                            // cut any response off at the socket buffer.
                            let _ = stream.set_nonblocking(false);
                            let _ = serve(
                                &mut stream,
                                &served_state,
                                front_door,
                                &snapshot,
                                &actions,
                                &mut sessions,
                                &mut jobs,
                            );
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(20))
                        }
                        // Out of file descriptors, for one: those come back, so keep listening.
                        Err(error) => {
                            crate::paint::Paint::note(&format!("dashboard listener: {error}"));
                            thread::sleep(Duration::from_secs(1));
                        }
                    }
                }
            })?;
        Ok(Self {
            stopped,
            worker: Some(worker),
            socket,
            identity,
        })
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let _ = self.identity.remove_socket(&self.socket);
    }
}

/// Binds a private socket for Caddy, replacing only a dead one this proxy's evidence names.
pub(crate) fn listen(socket: &Path, evidence: &Path) -> Result<(UnixListener, private::Identity)> {
    sockets::prepare(socket)?;
    if socket.exists() {
        let old: private::Identity = private::read_json(evidence).with_context(|| {
            format!(
                "{} has no ownership evidence; preserving it",
                socket.display()
            )
        })?;
        ensure!(
            UnixStream::connect(socket).is_err(),
            "{} is still in use; preserving it",
            socket.display()
        );
        old.remove_socket(socket)?;
    }
    let listener = UnixListener::bind(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    let identity = private::Identity::read(socket)?;
    private::write_json(evidence, &identity)?;
    Ok((listener, identity))
}

fn serve(
    stream: &mut UnixStream,
    state: &Path,
    front_door: FrontDoor,
    snapshot: &Mutex<Snapshot>,
    actions: &environment::Actions,
    sessions: &mut auth::Sessions,
    jobs: &mut Jobs,
) -> Result<()> {
    stream.set_write_timeout(Some(Duration::from_millis(250)))?;
    let deadline = Instant::now() + Duration::from_millis(250);
    let mut bytes = Vec::new();
    while !bytes.windows(4).any(|part| part == b"\r\n\r\n") {
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(
            !remaining.is_zero() && bytes.len() < 64 * 1024,
            "dashboard request headers exceeded budget"
        );
        stream.set_read_timeout(Some(remaining))?;
        let mut buffer = [0; 1024];
        let size = stream.read(&mut buffer)?;
        ensure!(size > 0, "incomplete dashboard request");
        bytes.extend_from_slice(&buffer[..size]);
    }
    // Only Parcela's own ASCII headers matter here; an app's cookie can hold anything.
    let header = String::from_utf8_lossy(&bytes);
    let mut lines = header.split("\r\n");
    let mut request = lines.next().unwrap_or_default().split_whitespace();
    let method = request.next().unwrap_or_default();
    let target = request.next().unwrap_or_default();
    let mut host = None;
    let mut origin = None;
    let mut fetch_site = None;
    let mut environment = None;
    let mut hostname = None;
    let mut acting = false;
    let mut review_input = None;
    let mut settings_input = None;
    let mut access = None;
    let mut cookie = None;
    let mut domain_cookie = None;
    let mut user_agent = "";
    let mut fetch_dest = None;
    let mut pairing_poll = false;
    let mut client = "";
    let mut authorization = None;
    for line in lines.take_while(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':').context("invalid dashboard header")?;
        match name.to_ascii_lowercase().as_str() {
            "host" => {
                ensure!(host.is_none(), "duplicate dashboard host");
                host = Some(value.trim());
            }
            "authorization" => {
                ensure!(authorization.is_none(), "duplicate authorization");
                authorization = Some(value.trim());
            }
            "origin" => {
                ensure!(origin.is_none(), "duplicate dashboard origin");
                origin = Some(value.trim());
            }
            "sec-fetch-site" => fetch_site = Some(value.trim()),
            "x-parcela-environment" => environment = Some(value.trim()),
            "x-parcela-hostname" => hostname = Some(value.trim()),
            "x-parcela-action" => acting = value.trim() == "1",
            "x-parcela-settings" => {
                ensure!(settings_input.is_none(), "duplicate preferences");
                settings_input = Some(value.trim());
            }
            "x-parcela-input" => {
                ensure!(review_input.is_none(), "duplicate preview input");
                review_input = Some(value.trim());
            }
            // HTTP/2 may split cookies across several header lines.
            "cookie" => {
                cookie = cookie.or(crate::proxy::devices::cookie_token(value));
                domain_cookie = domain_cookie.or(crate::proxy::devices::named_cookie(
                    value,
                    crate::proxy::devices::DOMAIN_COOKIE,
                ));
            }
            "user-agent" => user_agent = value.trim(),
            "sec-fetch-dest" => fetch_dest = Some(value.trim()),
            "parcela-pairing" => pairing_poll |= value.trim() == "poll",
            "x-parcela-client" => client = value.trim(),
            "x-parcela-access" => {
                ensure!(access.is_none(), "duplicate dashboard access");
                access = Some(value.trim());
            }
            _ => (),
        }
    }
    let dashboard_authority = front_door
        .url(HOST)
        .trim_start_matches("https://")
        .to_owned();
    let path = target.split('?').next().unwrap_or_default();
    let dashboard =
        host == Some(dashboard_authority.as_str()) && access.is_none() && environment.is_none();
    let local =
        dashboard || (access == Some("local") && environment.is_some() && hostname.is_some());
    let authority = host.unwrap_or_default();
    let token = authorization
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    let read = matches!(method, "GET" | "HEAD");
    // Public shells and assets contain no inventory, offers, credentials or controls data.
    let public = read
        && matches!(
            path,
            "/" | "/app.js"
                | "/logs"
                | "/logs.js"
                | "/icon.png"
                | "/ui.css"
                | "/theme.js"
                | "/widget.js"
                | "/_parcela/"
                | "/_parcela/widget.js"
                | "/_parcela/badge.png"
                | "/_parcela/go"
                | "/_parcela/unavailable"
                | "/_parcela/unavailable.js"
        );
    let private_path = path.starts_with("/_parcela/")
        || (path == "/api/status" && read)
        || (dashboard && path == "/api/settings");
    let files = if local && private_path && !public {
        sessions.authorize(authority, environment, token, path)
    } else {
        None
    };
    let public_asset = path == "/widget.js";
    let foreign = origin.is_some_and(|origin| origin != front_door.url(HOST));
    let mut policy = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
    let mut extra = Vec::new();
    let device_policy;
    let login = local && path == "/_parcela/login";
    let allow = dashboard && path == "/_parcela/allow";
    let same_origin = origin.is_some_and(|value| value == format!("https://{authority}"));
    let denied = (401, "text/plain", b"Sign in with parcela ui\n".to_vec());
    let (status, mime, body) = if login && read {
        (
            200,
            "text/html; charset=utf-8",
            include_bytes!("dashboard/login.html").to_vec(),
        )
    } else if local && path == "/_parcela/login.js" && read {
        (
            200,
            "text/javascript; charset=utf-8",
            include_bytes!("dashboard/login.js").to_vec(),
        )
    } else if local && path == "/_parcela/login.css" && read {
        (
            200,
            "text/css; charset=utf-8",
            include_bytes!("dashboard/ui.css").to_vec(),
        )
    } else if login || allow {
        if !same_origin || method != "POST" || !acting {
            (403, "text/plain", b"Same-origin POST required\n".to_vec())
        } else if login {
            match sessions.exchange(state, authority, environment, token) {
                Some(token) => (200, "text/plain", token.into_bytes()),
                None => denied,
            }
        } else if files.is_none() {
            denied
        } else if let Some(url) = target
            .strip_prefix("/_parcela/allow?host=")
            .and_then(|host| sessions.allow(host, front_door))
        {
            (200, "text/plain", url.into_bytes())
        } else {
            (400, "text/plain", b"Invalid app hostname\n".to_vec())
        }
    } else if local && private_path && !public && files.is_none() {
        denied
    } else if path == "/api/settings"
        || path == "/_parcela/pulls"
        || target.starts_with("/_parcela/worktrees/")
    {
        if !dashboard
            || foreign
            || fetch_site == Some("cross-site")
            || (method == "POST" && (!same_origin || !acting))
        {
            (403, "text/plain", b"Dashboard access required".to_vec())
        } else if let Some(session) = files {
            if path == "/api/settings" {
                settings::respond(method, target, settings_input, front_door, state)
            } else if let Some(route) = target.strip_prefix("/_parcela/worktrees/") {
                jobs.worktrees.respond(method, route, session, state)
            } else {
                jobs.inbox
                    .respond(method, &target[path.len()..], session, review_input)
            }
        } else {
            denied
        }
    } else if matches!(access, Some("device" | "domain-device")) {
        let domain_scope = if access == Some("domain-device") {
            Some(environment.context("missing device scope")?)
        } else {
            None
        };
        let answer = crate::proxy::devices::answer(
            state,
            &crate::proxy::devices::Ask {
                host: hostname.context("missing device hostname")?,
                domain_scope,
                lan_scope: environment.filter(|_| domain_scope.is_none()),
                cookie: if domain_scope.is_some() {
                    domain_cookie
                } else {
                    cookie
                },
                navigation: !pairing_poll
                    && (fetch_dest == Some("document")
                        || (domain_scope.is_none() && fetch_dest.is_none())),
                user_agent,
                address: client,
            },
        )?;
        device_policy = crate::proxy::devices::policy(answer.nonce.as_deref());
        policy = &device_policy;
        extra = answer.headers;
        (answer.status, answer.mime, answer.body)
    } else if access == Some("certificate") {
        let answer = crate::proxy::devices::certificate(state, path)?;
        device_policy = crate::proxy::devices::policy(None);
        policy = &device_policy;
        extra = answer.headers;
        (answer.status, answer.mime, answer.body)
    } else if let (true, Some(path)) = (dashboard, target.strip_prefix("/_parcela/devices")) {
        let response = environment::devices(method, path, host, origin, acting, state);
        (response.status, response.mime, response.body)
    } else if let (Some(environment), Some(hostname), Some(path)) =
        (environment, hostname, target.strip_prefix("/_parcela/"))
    {
        let response = environment::respond(
            &environment::Request {
                method,
                target: path,
                files: files.unwrap_or_default(),
                host,
                origin,
                acting,
                local: access == Some("local"),
                shared: access == Some("shared"),
                lan: access == Some("lan"),
                environment,
                hostname,
            },
            state,
            &front_door.url(HOST),
            snapshot,
            actions,
        );
        if let Some(response_policy) = response.policy {
            policy = response_policy;
        }
        (response.status, response.mime, response.body)
    } else if let (true, Some(path)) = (dashboard, target.strip_prefix("/_parcela/")) {
        // The dashboard's own name: Caddy deletes the environment headers, so this is the full
        // panel that manages every environment.
        let response = environment::respond(
            &environment::Request {
                method,
                target: path,
                files: files.unwrap_or_default(),
                host,
                origin,
                acting,
                local: true,
                shared: false,
                lan: false,
                environment: "",
                hostname: HOST,
            },
            state,
            &front_door.url(HOST),
            snapshot,
            actions,
        );
        if let Some(response_policy) = response.policy {
            policy = response_policy;
        }
        (response.status, response.mime, response.body)
    } else if !dashboard {
        (403, "text/plain", b"Unknown dashboard host\n".to_vec())
    } else if method != "GET" && method != "HEAD" {
        (405, "text/plain", b"Read-only dashboard\n".to_vec())
    } else if !public_asset
        && (foreign || (path == "/api/status" && fetch_site == Some("cross-site")))
    {
        (
            403,
            "text/plain",
            b"Cross-origin inventory request refused\n".to_vec(),
        )
    } else {
        match path {
            "/" => (
                200,
                "text/html; charset=utf-8",
                include_bytes!("dashboard/index.html").to_vec(),
            ),
            "/worktrees/new" => (
                200,
                "text/html; charset=utf-8",
                include_bytes!("dashboard/worktree.html").to_vec(),
            ),
            "/worktree.js" => (
                200,
                "text/javascript; charset=utf-8",
                include_bytes!("dashboard/worktree.js").to_vec(),
            ),
            "/logs" => (
                200,
                "text/html; charset=utf-8",
                include_bytes!("dashboard/logs.html").to_vec(),
            ),
            "/logs.js" => (
                200,
                "text/javascript; charset=utf-8",
                include_bytes!("dashboard/logs.js").to_vec(),
            ),
            "/theme.js" => (
                200,
                "text/javascript; charset=utf-8",
                include_bytes!("dashboard/theme.js").to_vec(),
            ),
            "/app.js" => (
                200,
                "text/javascript; charset=utf-8",
                include_bytes!("dashboard/app.js").to_vec(),
            ),
            "/icon.png" => (
                200,
                "image/png",
                include_bytes!("dashboard/icon.png").to_vec(),
            ),
            "/ui.css" => (
                200,
                "text/css; charset=utf-8",
                include_bytes!("dashboard/ui.css").to_vec(),
            ),
            "/widget.js" => (
                200,
                "text/javascript; charset=utf-8",
                widget(&front_door.url(HOST)),
            ),
            "/api/status" => (
                200,
                "application/json",
                serde_json::to_vec(
                    &*snapshot
                        .lock()
                        .map_err(|_| anyhow::anyhow!("inventory cache unavailable"))?,
                )?,
            ),
            _ => (404, "text/plain", b"No Parcela page here\n".to_vec()),
        }
    };
    write!(
        stream,
        "HTTP/1.1 {status} {}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: {policy}\r\n{}Connection: close\r\n\r\n",
        match status {
            200 => "OK",
            202 => "Accepted",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            409 => "Conflict",
            500 => "Internal Server Error",
            _ => "Error",
        },
        body.len(),
        extra
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect::<String>()
    )?;
    if method != "HEAD" {
        stream.write_all(&body)?;
    }
    Ok(())
}

fn widget(dashboard: &str) -> Vec<u8> {
    include_str!("dashboard/widget.js")
        .replace(
            "'__PARCELA_DASHBOARD__'",
            &Value::from(dashboard).to_string(),
        )
        .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn browser_inventory_only_contains_the_declared_public_fields() {
        let row = json!({
            "workspace": {"id":"id", "project_id":"demo", "label":"auth", "source":"/private/source"},
            "recorded_session": {"token":"secret", "generation":12},
            "live": {"owner_pid":123}, "diagnostic":"private failure",
            "state":"ready", "url":"https://auth-demo.localhost:1443",
            "urls":{"web":"https://auth-demo.localhost:1443"},
            "processes":[{"name":"web", "state":"running", "pid":42, "command":"secret command"}]
        });
        let public = serde_json::to_value(Environment::from_row(&row)).unwrap();
        assert_eq!(
            public,
            json!({"id":"id", "project":"demo", "name":"auth", "state":"ready", "url":"https://auth-demo.localhost:1443", "services":[{"name":"web", "url":"https://auth-demo.localhost:1443","state":"unknown","published":false,"shared":[]}], "processes":[{"name":"web", "state":"running", "pid":42}]})
        );
    }

    #[test]
    fn dashboard_reports_only_verified_ports_and_shared_origins() {
        let mut row = json!({
            "workspace":{"role":"preview","vcs":"git"},
            "git":{"branch":"feat/branch","head":"aabbccdd12345678"},
            "recorded_session":{"backend_port":12345,"token":"secret"},
            "state":"unhealthy",
            "url":"https://shop.localhost:1443/?token=secret",
            "urls":{"api":"https://api-shop.localhost:1443","web":"https://shop.localhost:1443",
                "secret":"https://user:password@hidden.example"},
            "live":{
                "started_at_unix_ms":1000,"expires_at_unix_ms":9000,
                "router_owned":true,"route_published":true,
                "endpoints":{
                    "api":{"listener_owned":true,"http_ready":false,"backend_port":6123},
                    "web":{"public_url":"https://shop.localhost:1443",
                        "listener_owned":true,"http_ready":true,"backend_port":6124,
                        "shared":["https://shop.example","https://shop.local:1443","https://shop.example/?key=secret"],
                        "shared_kinds":{"https://shop.example":"domain","https://shop.local:1443":"lan",
                            "https://shop.example/?key=secret":"domain"}}
                }
            }
        });
        let snapshot = |row: &Value| serde_json::to_value(Environment::from_row(row)).unwrap();
        let data = snapshot(&row);
        assert!(!data.to_string().contains("secret"));
        assert_eq!(data["branch"], "feat/branch");
        assert_eq!(data["revision"], "aabbccdd");
        assert_eq!(data["started_at_unix_ms"], 1000);
        assert_eq!(data["expires_at_unix_ms"], 9000);
        assert_eq!(data["services"][0]["state"], "unhealthy");
        assert_eq!(data["services"][1]["state"], "ready");
        assert_eq!(data["services"][1]["backend_port"], 6124);
        assert_eq!(data["services"][1]["published"], true);
        assert_eq!(
            data["services"][1]["access"]["https://shop.example"],
            "Domain"
        );
        row["live"]["route_published"] = json!(false);
        let withdrawn = snapshot(&row);
        assert_eq!(withdrawn["services"][1]["published"], false);
        assert!(withdrawn["services"][1].get("access").is_none());
        row["live"]["route_published"] = json!(true);
        assert_eq!(
            data["services"][1]["shared"],
            json!(["https://shop.example"])
        );

        row["state"] = json!("stopped");
        row["live"] = Value::Null;
        let data = snapshot(&row);
        assert_eq!(data["services"][1]["state"], "stopped");
        assert_eq!(data["services"][1]["shared"], json!([]));
        assert!(data["services"][1].get("backend_port").is_none());
        assert!(data.get("started_at_unix_ms").is_none());
    }

    #[test]
    fn health_failures_distinguish_startup_lost_listeners_and_proxy_checks() {
        let mut row = json!({
            "state":"starting",
            "urls":{"web":"https://app.localhost:1443"},
            "live":{"endpoints":{"web":{
                "listener_owned":false, "http_ready":false, "healthcheck":"/private?token=secret"
            }}}
        });
        let failure = |row: &Value| {
            serde_json::to_value(Environment::from_row(row)).unwrap()["services"][0]["failure"]
                .clone()
        };
        assert!(failure(&row).is_null());
        row["live"]["endpoints"]["web"]["last_success_unix_ms"] = json!(123);
        assert_eq!(
            failure(&row),
            json!({"kind":"listener", "last_success_unix_ms":123})
        );
        row["state"] = json!("unhealthy");
        row["live"]["endpoints"]["web"]["listener_owned"] = json!(true);
        assert_eq!(
            failure(&row),
            json!({"kind":"http", "last_success_unix_ms":123})
        );
        row["live"]["endpoints"]["web"]["http_ready"] = json!(true);
        row["live"]["router_owned"] = json!(false);
        assert_eq!(failure(&row)["kind"], "proxy");
        row["live"]["router_owned"] = json!(true);
        row["live"]["route_published"] = json!(false);
        assert_eq!(failure(&row)["kind"], "route");
    }

    fn response(request: &str) -> String {
        response_in(Path::new("/nonexistent"), request)
    }

    fn response_in(state: &Path, request: &str) -> String {
        with_sessions(state, request, auth::Sessions::new("test".into()))
    }

    fn authorized(state: &Path, request: &str) -> String {
        let router = crate::proxy::router::Router {
            front_door: FrontDoor::on(1443),
            token: "test".into(),
            protocol: crate::proxy::router::PROTOCOL,
            version: "test".into(),
        };
        let mut sessions = auth::Sessions::new(router.token.clone());
        private::directory(&state.join("proxy")).unwrap();
        let url = login_url(state, &router).unwrap();
        let ticket = url.split_once('#').unwrap().1;
        let token = sessions
            .exchange(state, "parcela-dashboard.localhost:1443", None, ticket)
            .unwrap();
        let request =
            request.replacen("\r\n", &format!("\r\nAuthorization: Bearer {token}\r\n"), 1);
        with_sessions(state, &request, sessions)
    }

    fn with_sessions(state: &Path, request: &str, mut sessions: auth::Sessions) -> String {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let state = state.to_owned();
        let worker = thread::spawn(move || {
            serve(
                &mut server,
                &state,
                FrontDoor::on(1443),
                &Mutex::new(Snapshot::default()),
                &environment::Actions::default(),
                &mut sessions,
                &mut Jobs::default(),
            )
        });
        client.write_all(request.as_bytes()).unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        worker.join().unwrap().unwrap();
        String::from_utf8_lossy(&response).into_owned()
    }

    #[test]
    fn dashboard_page_frames_nothing_and_cannot_be_framed() {
        let page = response("GET / HTTP/1.1\r\nHost: parcela-dashboard.localhost:1443\r\n\r\n");
        assert!(page.starts_with("HTTP/1.1 200"));
        assert!(page.contains("frame-ancestors 'none'"));
        assert!(!page.contains("frame-src"));
        assert!(!page.contains("<iframe"));
        assert!(page.find("/theme.js").unwrap() < page.find("/ui.css").unwrap());
        for (path, status) in [
            ("/ui.css", 200),
            ("/theme.js", 200),
            ("/logs", 200),
            ("/worktrees/new", 200),
            ("/worktree.js", 200),
            ("/logs.js", 200),
            ("/workspace", 404),
        ] {
            let reply = response(&format!(
                "GET {path} HTTP/1.1\r\nHost: parcela-dashboard.localhost:1443\r\n\r\n"
            ));
            assert!(reply.starts_with(&format!("HTTP/1.1 {status}")), "{path}");
        }
    }

    #[test]
    fn preferences_require_the_authenticated_dashboard_and_same_origin_post() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        private::directory(&state).unwrap();
        let dashboard = "parcela-dashboard.localhost:1443";
        let action = "X-Parcela-Action: 1\r\n";
        let get = format!("GET /api/settings HTTP/1.1\r\nHost: {dashboard}\r\n\r\n");
        assert!(response(&get).starts_with("HTTP/1.1 401"));
        let post = |authority, origin, headers| {
            format!(
                "POST /api/settings HTTP/1.1\r\nHost: {authority}\r\nOrigin: https://{origin}\r\n{headers}\r\n"
            )
        };
        for request in [
            post(dashboard, dashboard, ""),
            post(dashboard, dashboard, "X-Parcela-Action: 0\r\n"),
            post(dashboard, "app.localhost:1443", action),
            post("app.localhost:1443", "app.localhost:1443", action),
            post(
                dashboard,
                dashboard,
                "X-Parcela-Action: 1\r\nSec-Fetch-Site: cross-site\r\n",
            ),
        ] {
            assert!(authorized(&state, &request).starts_with("HTTP/1.1 403"));
        }
        let missing_input = post(dashboard, dashboard, action);
        assert!(response(&missing_input).starts_with("HTTP/1.1 401"));
        assert!(authorized(&state, &missing_input).starts_with("HTTP/1.1 400"));
    }

    #[test]
    fn worktree_creation_requires_a_dashboard_grant_and_same_origin_action() {
        let root = tempfile::tempdir().unwrap();
        let state = &root.path().join("state");
        private::directory(state).unwrap();
        let dashboard = "parcela-dashboard.localhost:1443";
        let compare =
            format!("GET /_parcela/worktrees/id?compare=main HTTP/1.1\r\nHost: {dashboard}\r\n");
        assert!(response(&format!("{compare}\r\n")).starts_with("HTTP/1.1 401"));
        assert!(
            authorized(
                state,
                &format!("{compare}Sec-Fetch-Site: cross-site\r\n\r\n")
            )
            .starts_with("HTTP/1.1 403")
        );
        let target = "/_parcela/worktrees/id/name/confirm";
        let post = |host: &str, origin: &str, extra: &str| {
            format!(
                "POST {target} HTTP/1.1\r\nHost: {host}\r\nOrigin: https://{origin}\r\n{extra}\r\n"
            )
        };
        let action = "X-Parcela-Action: 1\r\n";
        assert!(response(&post(dashboard, dashboard, action)).starts_with("HTTP/1.1 401"));
        assert!(authorized(state, &post(dashboard, dashboard, "")).starts_with("HTTP/1.1 403"));
        assert!(
            authorized(state, &post(dashboard, "app.localhost:1443", action))
                .starts_with("HTTP/1.1 403")
        );

        let mut sessions = auth::Sessions::new("test".into());
        let app = "app.localhost:1443";
        let url = sessions
            .allow("app.localhost", FrontDoor::on(1443))
            .unwrap();
        let token = sessions
            .exchange(state, app, Some("id"), url.split_once('#').unwrap().1)
            .unwrap();
        let headers = format!(
            "{action}Authorization: Bearer {token}\r\nX-Parcela-Access: local\r\nX-Parcela-Environment: id\r\nX-Parcela-Hostname: app.localhost\r\n"
        );
        assert!(
            with_sessions(state, &post(app, app, &headers), sessions).starts_with("HTTP/1.1 403")
        );
    }

    #[test]
    fn github_inbox_requires_dashboard_session_and_explicit_same_origin_refresh() {
        let root = tempfile::tempdir().unwrap();
        let state = &root.path().join("state");
        private::directory(state).unwrap();
        let dashboard = "parcela-dashboard.localhost:1443";
        let get = format!("GET /_parcela/pulls HTTP/1.1\r\nHost: {dashboard}\r\n");
        assert!(response(&format!("{get}\r\n")).starts_with("HTTP/1.1 401"));
        assert!(authorized(state, &format!("{get}\r\n")).starts_with("HTTP/1.1 200"));
        assert!(
            authorized(state, &format!("{get}Sec-Fetch-Site: cross-site\r\n\r\n"))
                .starts_with("HTTP/1.1 403")
        );
        let post = get.replace("GET", "POST");
        let denied = |headers| {
            authorized(state, &format!("{post}{headers}\r\n\r\n")).starts_with("HTTP/1.1 403")
        };
        assert!(denied("Origin: https://parcela-dashboard.localhost:1443"));
        assert!(denied("X-Parcela-Action: 1"));
        assert!(denied("Origin: https://example.com\r\nX-Parcela-Action: 1"));
        for access in ["shared", "lan"] {
            assert!(
                response(&format!(
                    "{get}X-Parcela-Access: {access}\r\nX-Parcela-Environment: id\r\n\r\n"
                ))
                .starts_with("HTTP/1.1 403")
            );
        }
        let mut sessions = auth::Sessions::new("test".into());
        let app = "app.localhost:1443";
        let url = sessions
            .allow("app.localhost", FrontDoor::on(1443))
            .unwrap();
        let token = sessions
            .exchange(state, app, Some("id"), url.split_once('#').unwrap().1)
            .unwrap();
        let app_request = format!(
            "GET /_parcela/pulls HTTP/1.1\r\nHost: {app}\r\nAuthorization: Bearer {token}\r\nX-Parcela-Access: local\r\nX-Parcela-Environment: id\r\nX-Parcela-Hostname: app.localhost\r\n\r\n"
        );
        assert!(with_sessions(state, &app_request, sessions).starts_with("HTTP/1.1 403"));
    }

    #[test]
    fn a_large_or_non_utf8_header_does_not_break_a_request() {
        let cookie = "a".repeat(32 * 1024);
        let reply = response(&format!(
            "GET /widget.js HTTP/1.1\r\nHost: parcela-dashboard.localhost:1443\r\nCookie: {cookie}\r\n\r\n"
        ));
        assert!(reply.starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn dashboard_enforces_host_origin_and_read_only_methods() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("private");
        private::directory(&state).unwrap();
        let response = |request: &str| authorized(&state, request);
        assert!(
            response("GET /api/status HTTP/1.1\r\nHost: evil.example\r\n\r\n")
                .starts_with("HTTP/1.1 403")
        );
        assert!(response("GET /api/status HTTP/1.1\r\nHost: parcela-dashboard.localhost:1443\r\nOrigin: https://evil.example\r\n\r\n").starts_with("HTTP/1.1 403"));
        assert!(
            response("POST /api/status HTTP/1.1\r\nHost: parcela-dashboard.localhost:1443\r\n\r\n")
                .starts_with("HTTP/1.1 405")
        );
        let status = response(
            "GET /api/status HTTP/1.1\r\nHost: parcela-dashboard.localhost:1443\r\nOrigin: https://parcela-dashboard.localhost:1443\r\n\r\n",
        );
        assert!(status.starts_with("HTTP/1.1 200"));
        assert!(!status.contains("Access-Control-Allow-Origin"));
        assert!(response("GET /widget.js HTTP/1.1\r\nHost: parcela-dashboard.localhost:1443\r\nOrigin: https://demo.localhost:1443\r\n\r\n").starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn denied_device_poll_cannot_create_another_request() {
        let directory = tempfile::tempdir().unwrap();
        let state = &directory.path().join("private");
        private::directory(state).unwrap();
        let gate = "GET /_parcela/device HTTP/1.1\r\nHost: shop.local\r\nX-Parcela-Access: device\r\nX-Parcela-Environment: env1:web:direct\r\nX-Parcela-Hostname: shop.local\r\n";
        let waiting = response_in(state, &format!("{gate}Sec-Fetch-Dest: document\r\n\r\n"));
        let cookie = waiting
            .split("Set-Cookie: ")
            .nth(1)
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let id = &crate::proxy::devices::list(state).unwrap()[0].id;
        let dashboard = "parcela-dashboard.localhost:1443";
        let decide = |decision: &str, origin: &str| {
            authorized(
                state,
                &format!(
                    "POST /_parcela/devices/{id}/{decision} HTTP/1.1\r\nHost: {dashboard}\r\nOrigin: https://{origin}\r\nX-Parcela-Action: 1\r\n\r\n"
                ),
            )
        };
        assert!(decide("deny", "other.localhost").starts_with("HTTP/1.1 403"));
        assert!(decide("deny", dashboard).starts_with("HTTP/1.1 200"));
        assert!(!decide("approve", dashboard).starts_with("HTTP/1.1 200"));
        // The forward_auth subrequest is GET even when the browser polled with HEAD.
        let poll = response_in(
            state,
            &format!("{gate}Cookie: {cookie}\r\nParcela-Pairing: poll\r\n\r\n"),
        );
        assert!(poll.starts_with("HTTP/1.1 403"));
        assert!(!poll.contains("Set-Cookie:"));
        assert!(crate::proxy::devices::list(state).unwrap().is_empty());
    }

    #[test]
    fn only_the_dashboard_name_decides_about_devices() {
        let directory = tempfile::tempdir().unwrap();
        let state = &directory.path().join("private");
        private::directory(state).unwrap();
        let gate = "GET /_parcela/device HTTP/1.1\r\nHost: shop.local\r\nX-Parcela-Access: device\r\nX-Parcela-Environment: env1:web:direct\r\nX-Parcela-Hostname: shop.local\r\nX-Parcela-Client: 192.168.1.30\r\nUser-Agent: Phone\r\nSec-Fetch-Dest: document\r\n\r\n";
        let waiting = response_in(state, gate);
        assert!(waiting.starts_with("HTTP/1.1 403"), "{waiting}");
        assert!(waiting.contains("Set-Cookie: parcela_device="), "{waiting}");
        assert!(waiting.contains("Waiting for approval on"), "{waiting}");
        let token = waiting
            .split("parcela_device=")
            .nth(1)
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let id = crate::proxy::devices::list(state).unwrap()[0].id.clone();
        let dashboard = "parcela-dashboard.localhost:1443";
        let decide = |host: &str, origin: &str, acting: &str| {
            authorized(
                state,
                &format!(
                    "POST /_parcela/devices/{id}/approve HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\n{acting}\r\n"
                ),
            )
        };
        for refused in [
            decide(dashboard, "https://evil.example", "X-Parcela-Action: 1\r\n"),
            decide(dashboard, &format!("https://{dashboard}"), ""),
            decide(
                "shop.local",
                "https://shop.local",
                "X-Parcela-Action: 1\r\n",
            ),
        ] {
            assert!(!refused.starts_with("HTTP/1.1 200"), "{refused}");
        }
        assert_eq!(
            crate::proxy::devices::list(state).unwrap()[0].standing,
            crate::proxy::devices::Standing::Pending
        );
        let listed = authorized(
            state,
            &format!("GET /_parcela/devices HTTP/1.1\r\nHost: {dashboard}\r\n\r\n"),
        );
        assert!(listed.contains(&format!("\"id\":\"{id}\"")), "{listed}");
        assert!(!listed.contains("token"), "{listed}");
        let approved = decide(
            dashboard,
            &format!("https://{dashboard}"),
            "X-Parcela-Action: 1\r\n",
        );
        assert!(approved.starts_with("HTTP/1.1 200"), "{approved}");
        let allowed = response_in(
            state,
            &gate.replace(
                "\r\n\r\n",
                &format!("\r\nCookie: a=1; parcela_device={token}\r\n\r\n"),
            ),
        );
        assert!(allowed.starts_with("HTTP/1.1 200"), "{allowed}");
    }

    #[test]
    fn a_lan_name_gets_the_root_certificate_and_its_steps_without_pairing() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path();
        let root = crate::proxy::certificate(state);
        std::fs::create_dir_all(root.parent().unwrap()).unwrap();
        std::fs::write(&root, include_str!("../../tests/fixtures/root.crt")).unwrap();
        std::fs::write(root.with_file_name("root.key"), "PRIVATE KEY").unwrap();
        let request = |path: &str| {
            response_in(
                state,
                &format!(
                    "GET {path} HTTP/1.1\r\nHost: shop.local\r\nX-Parcela-Access: certificate\r\n\r\n"
                ),
            )
        };
        let file = request("/_parcela/ca.crt");
        assert!(file.starts_with("HTTP/1.1 200"), "{file}");
        assert!(file.contains("Content-Type: application/x-x509-ca-cert\r\n"));
        assert!(file.contains("Content-Disposition: attachment; filename=\"parcela-ca.crt\"\r\n"));
        assert!(!file.contains("PRIVATE KEY"));
        let page = request("/_parcela/certificate");
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        assert!(page.contains(&crate::proxy::fingerprint(
            &crate::proxy::certificate_der(state).unwrap()
        )));
        assert!(page.contains("Certificate Trust Settings"));
        assert!(request("/_parcela/ca.key").starts_with("HTTP/1.1 404"));
        assert!(request("/").starts_with("HTTP/1.1 404"));
        assert!(
            crate::proxy::devices::list(state).unwrap().is_empty(),
            "the certificate asks for no pairing"
        );
    }
}
