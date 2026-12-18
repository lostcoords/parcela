//! `/_parcela/` on an app host. Caddy names the environment in `X-Parcela-Environment`, the route's
//! own hostname in `X-Parcela-Hostname`, and sets `X-Parcela-Access`: `local` on a loopback name,
//! `shared` on a domain name, `lan` on a LAN name for an approved device. The dashboard name never
//! carries them. A shared name is read-only and sees no logs or opened files, which can hold
//! secrets and sign-in links; a LAN name sees only its own environment's name and state. A request with none of these accesses is refused.
use super::{Snapshot, widget};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};

const PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>Parcela</title></head><body style=\"margin:0;background:color-mix(in oklab,#122635 24%,oklch(21% 0 0))\"><script src=\"/_parcela/widget.js\" data-page></script></body></html>";

/// Where a row in another worktree's menu lands: the script carries the menu over and moves on.
const GO: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Parcela</title></head><body><script src=\"/_parcela/widget.js\" data-go></script></body></html>";
const BADGE: &[u8] = include_bytes!("badge.png");
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const UNAVAILABLE: &str = include_str!("unavailable.html");
const UNAVAILABLE_SCRIPT: &str = include_str!("unavailable.js");

pub(super) type Actions = Arc<Mutex<BTreeMap<String, Action>>>;

#[derive(Clone, Serialize)]
pub(super) struct Action {
    name: String,
    state: &'static str,
    message: Option<String>,
    at_unix_ms: u128,
}

pub(super) struct Request<'a> {
    pub method: &'a str,
    pub target: &'a str,
    pub files: &'a str,
    pub host: Option<&'a str>,
    pub origin: Option<&'a str>,
    pub acting: bool,
    pub local: bool,
    pub shared: bool,
    pub lan: bool,
    /// Empty on the dashboard's own name, which may manage every environment. An app page
    /// manages only its own project's, so a script on one app cannot stop another project or
    /// read its logs.
    pub environment: &'a str,
    pub hostname: &'a str,
}

impl Request<'_> {
    fn dashboard(&self) -> bool {
        self.environment.is_empty()
    }

    fn manages(&self, rows: &[Value], row: &Value) -> bool {
        self.dashboard()
            || find(rows, self.environment)
                .and_then(|own| own["workspace"]["project_id"].as_str())
                .is_some_and(|project| row["workspace"]["project_id"] == project)
    }
}

pub(super) struct Response {
    pub status: u16,
    pub mime: &'static str,
    pub body: Vec<u8>,
    pub policy: Option<&'static str>,
}
impl Response {
    fn json(status: u16, value: &Value) -> Self {
        Self::new(status, "application/json", value.to_string().into_bytes())
    }
    fn text(status: u16, text: &str) -> Self {
        Self::new(status, "text/plain", format!("{text}\n").into_bytes())
    }
    fn new(status: u16, mime: &'static str, body: Vec<u8>) -> Self {
        Self {
            status,
            mime,
            body,
            policy: None,
        }
    }
}

pub(super) fn respond(
    request: &Request,
    state: &Path,
    dashboard: &str,
    snapshot: &Mutex<Snapshot>,
    actions: &Actions,
) -> Response {
    if !request.local && !request.shared && !request.lan {
        return Response::text(403, "Only a .localhost name reaches Parcela");
    }
    if !request
        .environment
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Response::text(400, "Invalid environment");
    }
    let (path, query) = request
        .target
        .split_once('?')
        .unwrap_or((request.target, ""));
    let runtime = state.join("environments").join(request.environment);
    let rows = || {
        snapshot
            .lock()
            .map(|snapshot| snapshot.rows.clone())
            .unwrap_or_default()
    };
    if request.lan {
        return lan(request, path, &rows());
    }
    if request.shared {
        return shared(request, path, dashboard, &rows());
    }
    if request.method == "POST" {
        return act(request, path, query, state, &rows(), actions);
    }
    if request.method != "GET" && request.method != "HEAD" {
        return Response::text(405, "Method not allowed");
    }
    match path {
        "" => page(),
        "widget.js" => {
            if request.method == "GET" && !request.dashboard() {
                crate::state::private::mark_activity(&runtime);
            }
            Response::new(200, "text/javascript; charset=utf-8", widget(dashboard))
        }
        "badge.png" => Response::new(200, "image/png", BADGE.to_vec()),
        "unavailable" if !request.dashboard() => Response {
            policy: Some(POLICY),
            ..Response::new(
                503,
                "text/html; charset=utf-8",
                UNAVAILABLE.as_bytes().to_vec(),
            )
        },
        "go" if !request.dashboard() => Response {
            policy: Some(POLICY),
            ..Response::new(200, "text/html; charset=utf-8", GO.as_bytes().to_vec())
        },
        "unavailable.js" if !request.dashboard() => Response::new(
            200,
            "text/javascript; charset=utf-8",
            UNAVAILABLE_SCRIPT
                .replace("__PARCELA_DASHBOARD__", dashboard)
                .into_bytes(),
        ),
        "opens" if request.dashboard() => Response::text(404, "Not found"),
        "opens" => {
            let offers: Vec<_> = crate::proxy::opens::list(&runtime)
                .unwrap_or_default()
                .into_iter()
                .map(|open| Offer::new(open, request.hostname, request.files))
                .collect();
            Response::json(
                200,
                &json!({"now_unix_ms": crate::proxy::opens::now_unix_ms(), "opens": offers}),
            )
        }
        "environments" => {
            let actions = actions
                .lock()
                .map(|actions| actions.clone())
                .unwrap_or_default();
            // An app page sees its own project's environments; the dashboard's name lists them all.
            let rows = rows();
            let environments: Vec<_> = rows
                .iter()
                .filter(|row| request.manages(&rows, row))
                .map(|row| Listed::new(row, &rows, request, &actions))
                .collect();
            Response::json(200, &json!({"environments": environments}))
        }
        "logs" => logs(request, state, query, &rows(), actions),
        _ if request.dashboard() => Response::text(404, "Not found"),
        _ => file(&runtime, path),
    }
}

fn page() -> Response {
    Response {
        policy: Some(POLICY),
        ..Response::new(200, "text/html; charset=utf-8", PAGE.as_bytes().to_vec())
    }
}

/// What a domain name serves: the badge, this environment's state and the project's other running
/// environments to switch to. Nothing here changes anything or reads a log.
fn shared(request: &Request, path: &str, dashboard: &str, rows: &[Value]) -> Response {
    if request.method != "GET" && request.method != "HEAD" {
        return Response::text(403, "Only a .localhost name manages environments");
    }
    match path {
        "" => page(),
        "widget.js" => Response::new(200, "text/javascript; charset=utf-8", widget(dashboard)),
        "badge.png" => Response::new(200, "image/png", BADGE.to_vec()),
        "environments" => {
            let own = find(rows, request.environment);
            let route = own.and_then(|row| SharedRoute::find(row, request.hostname));
            let environments: Vec<_> = rows
                .iter()
                .filter(|row| {
                    own.is_some_and(|own| {
                        row["workspace"]["project_id"] == own["workspace"]["project_id"]
                    })
                })
                .filter(|row| key(row) == Some(request.environment) || row["state"] == "ready")
                .filter_map(|row| {
                    let current = key(row) == Some(request.environment);
                    let url = if current {
                        None
                    } else {
                        Some(route.as_ref()?.sibling(row)?)
                    };
                    Some(Listed::shared(row, current, url))
                })
                .collect();
            Response::json(200, &json!({"environments": environments}))
        }
        _ => Response::text(403, "Only a .localhost name shows this"),
    }
}

/// What a LAN name serves an approved device: the badge and its own environment's name and state.
/// No other environment, project, link, log or action, and the badge script there does not know
/// the dashboard's address.
fn lan(request: &Request, path: &str, rows: &[Value]) -> Response {
    if request.method != "GET" && request.method != "HEAD" {
        return Response::text(403, "Only a .localhost name manages environments");
    }
    match path {
        "widget.js" => Response::new(200, "text/javascript; charset=utf-8", widget("")),
        "badge.png" => Response::new(200, "image/png", BADGE.to_vec()),
        "lan" => {
            let own = find(rows, request.environment);
            Response::json(
                200,
                &json!({
                    "name": own.map(|row| &row["workspace"]["label"]),
                    "state": own.map(|row| &row["state"]),
                }),
            )
        }
        _ => Response::text(403, "Only a .localhost name shows this"),
    }
}

fn parameter(query: &str, name: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .and_then(|(_, value)| crate::proxy::opens::decode(&value.replace('+', " ")).ok())
}

fn key(row: &Value) -> Option<&str> {
    row["workspace"]["id"].as_str()
}

/// How a page names an environment: its registered id, or for a checkout Parcela found but nobody
/// started, the hostname `up` would give it. Only Start acts on such a checkout.
pub(super) fn handle(row: &Value) -> Option<&str> {
    key(row).or_else(|| row["workspace"]["hostname"].as_str())
}

fn find<'a>(rows: &'a [Value], wanted: &str) -> Option<&'a Value> {
    rows.iter().find(|row| key(row) == Some(wanted))
}

/// Only the authorized app on the current service receives its address list.
/// An unavailable route carries an explanation instead of a link a user could copy.
#[derive(Serialize)]
struct Address {
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    issue: Option<&'static str>,
}

impl Address {
    fn new(label: &str, url: &str, issue: Option<&'static str>) -> Self {
        Self {
            label: label.into(),
            url: issue.is_none().then(|| url.into()),
            issue,
        }
    }
}

/// Accept only an HTTPS origin, even when an old owner's reply contains an unexpected URL.
pub(super) fn origin(value: &str) -> bool {
    let Some(authority) = value.strip_prefix("https://") else {
        return false;
    };
    let host = match authority.split_once(':') {
        Some((host, port)) if port.parse::<std::num::NonZeroU16>().is_ok() => host,
        Some(_) => return false,
        None => authority,
    };
    host.contains('.')
        && host
            .split('.')
            .all(|part| crate::project::config::dns_label(part).is_ok())
}

fn addresses(row: &Value, hostname: &str) -> Vec<Address> {
    let live = &row["live"];
    let Some((name, endpoint)) = live["endpoints"]
        .as_object()
        .into_iter()
        .flatten()
        .find(|(_, endpoint)| endpoint["hostname"] == hostname)
    else {
        return Vec::new();
    };
    service_addresses(row, name, endpoint)
}

/// The dashboard uses the widget's publication checks. Never present a missing
/// publisher, an unverified address from an old owner, or a raw backend URL.
pub(super) fn shared_urls(row: &Value, name: &str) -> (Vec<String>, BTreeMap<String, String>) {
    let endpoint = &row["live"]["endpoints"][name];
    if endpoint["shared"].as_array().is_none_or(Vec::is_empty) {
        return Default::default();
    }
    service_addresses(row, name, endpoint)
        .into_iter()
        .skip(1) // The first address is always local.
        .filter_map(|address| address.url.map(|url| (url.clone(), (url, address.label))))
        .unzip()
}

fn service_addresses(row: &Value, name: &str, endpoint: &Value) -> Vec<Address> {
    let live = &row["live"];
    let Some(local) = endpoint["public_url"].as_str().filter(|url| origin(url)) else {
        return Vec::new();
    };
    let service_issue = (endpoint["listener_owned"] != true || endpoint["http_ready"] != true)
        .then_some("Service unavailable");
    let proxy_issue = service_issue.or_else(|| {
        (live["router_owned"] != true || live["route_published"] != true)
            .then_some("Proxy route unavailable")
    });
    let mut addresses = vec![Address::new("Local", local, proxy_issue)];
    let publisher_issue = |kind: &str| {
        let publisher = format!("parcela-{kind}-{name}");
        let running = row["processes"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|process| process["name"] == publisher && process["state"] == "running");
        (!running).then_some("Publisher unavailable")
    };
    for url in endpoint["shared"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|url| origin(url))
    {
        let direct = endpoint["routes"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|r| {
                r["transport"] == "domain_tls"
                    && r["authority"].as_str() == url.strip_prefix("https://")
            });
        let (label, issue) = match endpoint["shared_kinds"][url].as_str() {
            Some("domain") if direct => ("Tailnet Service", proxy_issue),
            Some("paired_domain") if direct => ("Paired Service", proxy_issue),
            Some("lan") => (
                "Paired LAN",
                proxy_issue
                    .or_else(|| {
                        // A sibling's mDNS conflict does not invalidate this service.
                        let unavailable = live["unavailable_lan"]
                            .as_object()
                            .filter(|failures| !failures.is_empty())
                            .map_or(live["lan_published"] != true, |failures| {
                                failures.contains_key(name)
                            });
                        unavailable.then_some("LAN listener unavailable")
                    })
                    .or_else(|| publisher_issue("lan")),
            ),
            Some("tailscale") => (
                "Tailscale",
                proxy_issue.or_else(|| publisher_issue("tailscale")),
            ),
            Some("domain") => ("Domain", proxy_issue),
            Some("paired_domain") => ("Paired domain", proxy_issue),
            // Older owners report URLs without identifying the publisher.
            _ => ("Shared", Some("Restart to verify sharing")),
        };
        addresses.push(Address::new(label, url, issue));
    }
    if live["tailscale_published"] == false {
        addresses.push(Address::new(
            "Tailscale",
            "",
            Some("Tailscale route unavailable"),
        ));
    }
    for domain in live["unavailable_domains"].as_array().into_iter().flatten() {
        if let Some(name) = domain["name"].as_str() {
            addresses.push(Address::new(name, "", Some("Domain listener unavailable")));
        }
    }
    addresses
}

#[derive(Serialize)]
struct Listed {
    key: Option<String>,
    project: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    git: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at_unix_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_exists: Option<bool>,
    role: String,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery: Option<String>,
    current: bool,
    /// Whether this page may start, stop and read the logs of the environment.
    manageable: bool,
    url: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    services: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    addresses: Vec<Address>,
    processes: Vec<Value>,
    action: Option<Action>,
}
impl Listed {
    fn new(
        row: &Value,
        rows: &[Value],
        request: &Request,
        actions: &BTreeMap<String, Action>,
    ) -> Self {
        let string = |field: &Value| field.as_str().unwrap_or_default().to_owned();
        let key = handle(row).map(str::to_owned);
        let current = !request.dashboard() && key.as_deref() == Some(request.environment);
        Self {
            project: string(&row["workspace"]["project_id"]),
            name: string(&row["workspace"]["label"]),
            git: crate::project::discovery::git_label(row),
            expires_at_unix_ms: row["live"]["expires_at_unix_ms"].as_u64(),
            source_exists: row["source_exists"].as_bool(),
            role: string(&row["workspace"]["role"]),
            state: string(&row["state"]),
            recovery: row["recovery"].as_str().map(str::to_owned),
            current,
            addresses: if current {
                addresses(row, request.hostname)
            } else {
                Vec::new()
            },
            manageable: key.is_some()
                && request.manages(rows, row)
                && (self::key(row).is_some()
                    || rows
                        .iter()
                        .filter(|other| handle(other) == key.as_deref())
                        .count()
                        == 1),
            url: row["url"].as_str().map(str::to_owned),
            services: row["urls"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(name, url)| Some((name.clone(), url.as_str()?.to_owned())))
                .collect(),
            processes: row["processes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|process| json!({"name": process["name"], "state": process["state"]}))
                .collect(),
            // A checkout started from a page ran its action under its hostname, before `up`
            // registered it, so the row shows whichever of the two ran last.
            action: [key.as_deref(), row["workspace"]["hostname"].as_str()]
                .into_iter()
                .flatten()
                .filter_map(|name| actions.get(name))
                .max_by_key(|action| action.at_unix_ms)
                .cloned(),
            key,
        }
    }
}

/// Only link to the same service on a sibling actually published in this
/// namespace. A local name alone says nothing about its sharing policy.
struct SharedRoute<'a> {
    service: &'a str,
    domain: &'a str,
}

impl<'a> SharedRoute<'a> {
    fn find(row: &'a Value, hostname: &'a str) -> Option<Self> {
        let (label, domain) = hostname.split_once('.')?;
        let url = format!("https://{hostname}");
        let (service, endpoint) = row["live"]["endpoints"]
            .as_object()?
            .iter()
            .find(|(_, endpoint)| endpoint["shared_kinds"][&url] == "domain")?;
        let local = endpoint["hostname"].as_str()?.strip_suffix(".localhost")?;
        (label == local).then_some(())?;
        Some(Self { service, domain })
    }

    fn sibling(&self, row: &Value) -> Option<String> {
        let endpoint = &row["live"]["endpoints"][self.service];
        let label = endpoint["hostname"].as_str()?.strip_suffix(".localhost")?;
        let url = format!("https://{label}.{}", self.domain);
        (origin(&url) && endpoint["shared_kinds"][&url] == "domain").then_some(url)
    }
}

impl Listed {
    /// A row for a shared name: no id, processes or actions.
    fn shared(row: &Value, current: bool, url: Option<String>) -> Self {
        let string = |field: &Value| field.as_str().unwrap_or_default().to_owned();
        Self {
            key: None,
            recovery: None,
            git: None,
            expires_at_unix_ms: None,
            source_exists: None,
            project: string(&row["workspace"]["project_id"]),
            name: string(&row["workspace"]["label"]),
            role: string(&row["workspace"]["role"]),
            state: string(&row["state"]),
            current,
            manageable: false,
            url,
            services: BTreeMap::new(),
            addresses: Vec::new(),
            processes: Vec::new(),
            action: None,
        }
    }
}

fn restartable(row: &Value, service: &str) -> bool {
    row["source_exists"] == true
        && row["processes"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|process| process["name"] == service && process["restartable"] == true)
}

fn logs(
    request: &Request,
    state: &Path,
    query: &str,
    rows: &[Value],
    actions: &Actions,
) -> Response {
    let Some((id, row)) = parameter(query, "environment")
        .and_then(|wanted| find(rows, &wanted).map(|row| (wanted, row)))
    else {
        return Response::text(404, "No such environment");
    };
    if !request.manages(rows, row) {
        return Response::text(403, "Open the dashboard for another project's logs");
    }
    let directory = crate::environment::logs::directory(&state.join("environments").join(&id));
    let names = crate::environment::logs::names(&directory).unwrap_or_default();
    let process = parameter(query, "process")
        .filter(|name| names.contains(name))
        .or_else(|| names.iter().find(|name| *name == "web").cloned())
        .or_else(|| names.first().cloned());
    let count = parameter(query, "lines")
        .and_then(|lines| lines.parse().ok())
        .unwrap_or(200usize)
        .min(2000);
    let lines = process
        .as_ref()
        .map(|name| crate::environment::logs::tail(&directory, name, count).unwrap_or_default())
        .unwrap_or_default();
    let action = actions.lock().ok().and_then(|a| a.get(&id).cloned());
    let restartable = process.as_ref().is_some_and(|name| restartable(row, name));
    let busy = action.as_ref().is_some_and(|a| a.state == "running");
    let notice = action
        .filter(|a| {
            process
                .as_ref()
                .is_some_and(|name| a.name == format!("restart {name}"))
                && (busy
                    || crate::proxy::opens::now_unix_ms().saturating_sub(a.at_unix_ms) < 10_000)
        })
        .map(|a| match a.state {
            "running" => "Restarting…",
            "done" => "Service restarted.",
            _ => "Restart failed. Check the service logs.",
        });
    Response::json(
        200,
        &json!({"processes": names, "process": process, "lines": lines, "restartable":restartable,"busy":busy,"notice":notice}),
    )
}

/// Start, stop or restart an environment through the CLI, in the background. Only environments
/// from the inventory can be named, only on a loopback name, only by a same-origin script (the
/// custom header makes a cross-site request preflight, which this server never approves), and
/// from an app page only its own project's. Starting a checkout nobody started runs `up` in it,
/// which registers it.
fn act(
    request: &Request,
    path: &str,
    query: &str,
    state: &Path,
    rows: &[Value],
    actions: &Actions,
) -> Response {
    if !request.acting || !same_origin(request.origin, request.host) {
        return Response::text(403, "Cross-origin action refused");
    }
    let Some((wanted, name)) = path
        .strip_prefix("environments/")
        .and_then(|rest| rest.rsplit_once('/'))
    else {
        return Response::text(404, "No such action");
    };
    let Some((key, row)) = crate::proxy::opens::decode(wanted).ok().and_then(|wanted| {
        let mut candidates = rows.iter().filter(|row| handle(row) == Some(&wanted));
        let row = candidates.next()?;
        // Unregistered siblings can have the same proposed hostname. Never
        // start whichever checkout happened to appear first in the inventory.
        candidates.next().is_none().then_some((wanted, row))
    }) else {
        return Response::text(404, "No such environment");
    };
    if !request.manages(rows, row) {
        return Response::text(403, "Manage other projects from the dashboard");
    }
    if name != "stop" && row["source_exists"] == false {
        return Response::text(
            409,
            "Checkout missing. Check whether it was moved or removed.",
        );
    }
    // Never interpret a malformed service request as a full restart.
    let service;
    let arguments: &[&str] = match (name, query) {
        ("start", "") => &["up", "--detach"],
        ("stop", "") => &["down"],
        ("restart", "") => &["restart", "--detach"],
        ("restart-service", _) => {
            let Some(target) = parameter(query, "service").filter(|_| !query.contains('&')) else {
                return Response::text(400, "Choose one service");
            };
            if !restartable(row, &target) {
                return Response::text(409, "This service cannot restart independently right now.");
            }
            service = target;
            &["restart", "--", &service]
        }
        _ => return Response::text(404, "No such action"),
    };
    let Some(parcela) = super::executable() else {
        return Response::text(500, "Parcela executable unavailable");
    };
    let mut command = Command::new(parcela);
    command.arg("--state-dir").arg(state);
    if self::key(row).is_some() {
        command.arg("--workspace").arg(&key);
    } else if let ("start", Some(source)) = (name, row["workspace"]["source"].as_str()) {
        command.current_dir(source);
    } else {
        return Response::text(409, "Start this checkout first");
    }
    command.args(arguments).stdin(Stdio::null());
    // The proxy keeps the environment of the run that started it. Its sharing variables never
    // apply to what a page starts; the host's `sharing` settings do, as for any `up`.
    for name in crate::share::VARIABLES {
        command.env_remove(name);
    }
    let Ok(mut actions_now) = actions.lock() else {
        return Response::text(500, "Actions unavailable");
    };
    if actions_now
        .get(&key)
        .is_some_and(|action| action.state == "running")
    {
        return Response::text(409, "Another action is still running");
    }
    let running = Action {
        name: match arguments {
            ["restart", "--", service] => format!("restart {service}"),
            _ => name.to_owned(),
        },
        state: "running",
        message: None,
        at_unix_ms: crate::proxy::opens::now_unix_ms(),
    };
    let finished = Arc::clone(actions);
    let (key_now, running_now) = (key.clone(), running.clone());
    let spawned = std::thread::Builder::new()
        .name("parcela-action".into())
        .spawn(move || {
            let result = command.output();
            let action = Action {
                at_unix_ms: crate::proxy::opens::now_unix_ms(),
                state: match &result {
                    Ok(output) if output.status.success() => "done",
                    _ => "failed",
                },
                message: match result {
                    Ok(output) if !output.status.success() => {
                        String::from_utf8_lossy(&output.stderr)
                            .lines()
                            .rev()
                            .find(|line| !line.trim().is_empty())
                            .map(str::to_owned)
                    }
                    Err(error) => Some(error.to_string()),
                    Ok(_) => None,
                },
                ..running
            };
            if let Ok(mut actions) = finished.lock() {
                actions.insert(key, action);
            }
        });
    match spawned {
        Ok(_) => {
            actions_now.insert(key_now, running_now);
            Response::json(202, &json!({"accepted": true}))
        }
        Err(_) => Response::text(500, "Could not start the action"),
    }
}

fn same_origin(origin: Option<&str>, host: Option<&str>) -> bool {
    match (origin, host) {
        (Some(origin), Some(host)) => origin.split_once("://").map(|(_, rest)| rest) == Some(host),
        _ => false,
    }
}

/// `/_parcela/devices` on the dashboard's own name: the devices that asked to reach LAN shares, and
/// approving or revoking one. Decisions take the same same-origin script rule as actions,
/// and LAN names never reach this path, so a device cannot approve itself.
pub(super) fn devices(
    method: &str,
    path: &str,
    host: Option<&str>,
    origin: Option<&str>,
    acting: bool,
    state: &Path,
) -> Response {
    match (method, path) {
        ("GET" | "HEAD", "") => match crate::proxy::devices::list(state) {
            Ok(devices) => Response::json(
                200,
                &json!({"devices": devices.iter().map(|device| device.public()).collect::<Vec<_>>()}),
            ),
            Err(_) => Response::text(500, "Device list unavailable"),
        },
        ("POST", _) if !acting || !same_origin(origin, host) => {
            Response::text(403, "Cross-origin action refused")
        }
        ("POST", path) => {
            let Some((id, decision)) = path
                .strip_prefix('/')
                .and_then(|rest| rest.split_once('/'))
                .and_then(|(id, name)| Some((id, crate::proxy::devices::Decision::parse(name)?)))
            else {
                return Response::text(404, "No such action");
            };
            match crate::proxy::devices::decide(state, id, decision) {
                Ok(device) => Response::json(200, &device.public()),
                Err(error) => Response::text(404, &format!("{error:#}")),
            }
        }
        _ => Response::text(405, "Method not allowed"),
    }
}

fn file(runtime: &Path, path: &str) -> Response {
    let not_found = Response::text(404, "No Parcela page here");
    let Some((id, name)) = path
        .strip_prefix("files/")
        .and_then(|rest| rest.split_once('/').map(|(_, path)| path))
        .and_then(|rest| rest.split_once('/'))
    else {
        return not_found;
    };
    let Ok(name) = crate::proxy::opens::decode(name) else {
        return not_found;
    };
    match crate::proxy::opens::sibling(runtime, id, &name)
        .and_then(|file| Ok((std::fs::read(&file)?, file)))
    {
        Ok((body, file)) => Response {
            policy: Some(
                "sandbox allow-popups allow-popups-to-escape-sandbox allow-top-navigation-by-user-activation; default-src 'self' data: https:; style-src 'self' 'unsafe-inline' https:; script-src 'none'; frame-ancestors 'self'",
            ),
            ..Response::new(200, content_type(&file), body)
        },
        Err(_) => not_found,
    }
}

#[derive(Serialize)]
struct Offer {
    id: String,
    at_unix_ms: u128,
    href: String,
    label: String,
}
impl Offer {
    fn new(open: crate::proxy::opens::Open, hostname: &str, files: &str) -> Self {
        let (href, label) = match &open.target {
            crate::proxy::opens::Target::Url { url } => {
                let rest = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
                let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
                let host = authority
                    .rsplit_once(':')
                    .map_or(authority, |(host, _)| host);
                // Leading slashes would make `//other.example/` a link to another host.
                let href = if host.eq_ignore_ascii_case(hostname) {
                    format!("/{}", path.trim_start_matches(['/', '\\']))
                } else {
                    url.clone()
                };
                (href, rest.to_owned())
            }
            crate::proxy::opens::Target::File { path } => {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let label = open.title.clone().unwrap_or_else(|| name.clone());
                let key = super::auth::file_key(files, &open.id);
                (
                    format!("/_parcela/files/{key}/{}/{}", open.id, escape(&name)),
                    label,
                )
            }
        };
        Self {
            id: open.id,
            at_unix_ms: open.at_unix_ms,
            href,
            label,
        }
    }
}

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("txt" | "eml") => "text/plain; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

fn escape(name: &str) -> String {
    name.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::opens::{Open, Target};

    fn offer(target: Target) -> Offer {
        let open = Open {
            id: "id".into(),
            at_unix_ms: 0,
            target,
            title: None,
        };
        Offer::new(open, "shop.localhost", "grant")
    }

    fn snapshot() -> Mutex<Snapshot> {
        Mutex::new(Snapshot {
            rows: vec![
                json!({"workspace": {"id": "abc", "project_id": "shop", "source": "/src/shop"}}),
                json!({"workspace": {"id": "sib", "project_id": "shop", "hostname": "sib-shop.localhost", "source": "/src/auth"}}),
                json!({"workspace": {"id": "xyz", "project_id": "blog", "source": "/src/blog"}}),
                json!({"workspace": {"project_id": "shop", "hostname": "new-shop.localhost", "source": "/src/new"},
                    "state": "not started"}),
                json!({"workspace": {"source": "/src/odd"}}),
            ],
            ..Snapshot::default()
        })
    }

    fn request<'a>(
        method: &'a str,
        path: &'a str,
        local: bool,
        environment: &'a str,
    ) -> Request<'a> {
        let host = if environment.is_empty() {
            "parcela-dashboard.localhost:1443"
        } else {
            "shop.localhost:1443"
        };
        Request {
            method,
            target: path,
            files: "grant",
            host: Some(host),
            origin: Some(if environment.is_empty() {
                "https://parcela-dashboard.localhost:1443"
            } else {
                "https://shop.localhost:1443"
            }),
            acting: true,
            local,
            shared: false,
            lan: false,
            environment,
            hostname: "shop.localhost",
        }
    }

    fn post(path: &str, local: bool, environment: &str, actions: &Actions) -> u16 {
        let request = request("POST", path, local, environment);
        respond(
            &request,
            Path::new("/nonexistent"),
            "",
            &snapshot(),
            actions,
        )
        .status
    }

    #[test]
    fn actions_refuse_shares_paths_other_projects_and_a_second_action() {
        let actions = Actions::default();
        assert_eq!(post("environments/abc/stop", false, "abc", &actions), 403);
        assert_eq!(
            post("environments/%2Fsrc%2Fnew/start", true, "abc", &actions),
            404
        );
        assert_eq!(post("environments/abc/delete", true, "abc", &actions), 404);
        for (path, status) in [
            ("environments/abc/restart-service", 400),
            ("environments/abc/restart-service?service=api", 409),
            ("environments/abc/restart-service?service=--help", 409),
            ("environments/abc/restart?service=web", 404),
            ("environments/xyz/restart-service?service=api", 403),
        ] {
            assert_eq!(post(path, true, "abc", &actions), status);
        }
        assert_eq!(
            post(
                "environments/new-shop.localhost/start",
                true,
                "xyz",
                &actions
            ),
            403,
            "another project's checkout"
        );
        assert_eq!(
            post(
                "environments/new-shop.localhost/stop",
                true,
                "abc",
                &actions
            ),
            409,
            "a checkout nobody started only starts"
        );
        let running = Action {
            name: "start".into(),
            state: "running",
            message: None,
            at_unix_ms: 0,
        };
        actions.lock().unwrap().insert("abc".into(), running);
        assert_eq!(post("environments/abc/stop", true, "abc", &actions), 409);
        assert!(actions.lock().unwrap().len() == 1, "nothing else ran");
    }

    #[test]
    fn missing_sources_cannot_be_started_or_restarted() {
        let actions = Actions::default();
        let status = snapshot();
        status.lock().unwrap().rows[0]["source_exists"] = json!(false);
        for path in ["environments/abc/start", "environments/abc/restart"] {
            let request = request("POST", path, true, "abc");
            let response = respond(&request, Path::new("/nonexistent"), "", &status, &actions);
            assert_eq!(response.status, 409);
        }
        assert!(actions.lock().unwrap().is_empty());
    }

    #[test]
    fn an_app_page_manages_its_own_project_and_the_dashboard_every_one() {
        let actions = Actions::default();
        let status = |method, path: &str, environment| {
            let request = request(method, path, true, environment);
            respond(
                &request,
                Path::new("/nonexistent"),
                "",
                &snapshot(),
                &actions,
            )
            .status
        };
        assert_eq!(status("POST", "environments/xyz/stop", "abc"), 403);
        assert_eq!(status("GET", "logs?environment=xyz", "abc"), 403);
        assert_eq!(status("GET", "logs?environment=abc", "abc"), 200);
        assert_eq!(status("GET", "logs?environment=sib", "abc"), 200);
        assert_eq!(status("GET", "logs?environment=xyz", ""), 200);
        assert_eq!(
            status("GET", "opens", ""),
            404,
            "the dashboard has no opened files"
        );
        actions.lock().unwrap().insert(
            "sib-shop.localhost".into(),
            Action {
                name: "start".into(),
                state: "failed",
                message: Some("setup failed".into()),
                at_unix_ms: 1,
            },
        );
        assert_eq!(status("GET", "go", "abc"), 200);
        assert_eq!(status("GET", "go", ""), 404, "the dashboard is no worktree");
        let listed = respond(
            &request("GET", "environments", true, "abc"),
            Path::new("/nonexistent"),
            "",
            &snapshot(),
            &actions,
        );
        let listed: Value = serde_json::from_slice(&listed.body).unwrap();
        let rows = listed["environments"].as_array().unwrap();
        let keys: Vec<_> = rows
            .iter()
            .map(|row| row["key"].as_str().unwrap())
            .collect();
        assert_eq!(
            keys,
            ["abc", "sib", "new-shop.localhost"],
            "an app page lists its own project only"
        );
        assert!(rows.iter().all(|row| row["manageable"] == true));
        assert_eq!(
            rows[1]["action"]["message"], "setup failed",
            "a start from before registration stays on the row"
        );
        let listed = respond(
            &request("GET", "environments", true, ""),
            Path::new("/nonexistent"),
            "",
            &snapshot(),
            &actions,
        );
        let listed: Value = serde_json::from_slice(&listed.body).unwrap();
        assert_eq!(listed["environments"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn only_the_current_local_service_lists_copyable_origins() {
        let mut own = json!({
            "workspace": {"id": "abc", "project_id": "shop"},
            "live": {
                "router_owned": true, "route_published": true, "lan_published": true,
                "endpoints": {
                    "web": {
                        "hostname": "shop.localhost", "public_url": "https://shop.localhost:1443",
                        "listener_owned": true, "http_ready": true,
                        "shared": ["https://shop.local:1443", "https://machine.tail.ts.net", "https://shop.dev.example", "https://shop.dev.example/login#secret", "https://user:secret@host.example"],
                        "shared_kinds": {"https://shop.local:1443": "lan", "https://machine.tail.ts.net": "tailscale", "https://shop.dev.example": "domain"}
                    },
                    "api": {"hostname": "api-shop.localhost", "public_url": "https://api-shop.localhost:1443"}
                }
            },
            "processes": [{"name": "parcela-lan-web", "state": "running"}, {"name": "parcela-tailscale-web", "state": "running"}]
        });
        let req = request("GET", "environments", true, "abc");
        let listed = |row: &Value| {
            serde_json::to_value(Listed::new(
                row,
                std::slice::from_ref(row),
                &req,
                &BTreeMap::new(),
            ))
            .unwrap()
        };
        assert_eq!(
            listed(&own)["addresses"],
            json!([
                {"label":"Local", "url":"https://shop.localhost:1443"},
                {"label":"Paired LAN", "url":"https://shop.local:1443"},
                {"label":"Tailscale", "url":"https://machine.tail.ts.net"},
                {"label":"Domain", "url":"https://shop.dev.example"}
            ])
        );
        own["live"]["lan_published"] = json!(false);
        own["live"]["unavailable_lan"] = json!({"api": "mdns_conflict"});
        assert_eq!(
            listed(&own)["addresses"][1]["url"],
            "https://shop.local:1443"
        );
        own["live"]["unavailable_lan"] = Value::Null;
        own["processes"][1]["state"] = json!("restarting");
        let failed = listed(&own);
        for index in [1, 2] {
            assert!(failed["addresses"][index]["url"].is_null());
            assert!(failed["addresses"][index]["issue"].is_string());
        }
        own["live"]["endpoints"]["web"]["shared_kinds"] = Value::Null;
        let legacy = listed(&own);
        assert!(legacy["addresses"][1]["url"].is_null());
        assert_eq!(legacy["addresses"][1]["label"], "Shared");
        own["live"]["endpoints"]["web"]["shared"] = json!([]);
        own["live"]["unavailable_domains"] = json!([{"name":"dev.example", "port":1480}]);
        assert_eq!(
            listed(&own)["addresses"],
            json!([
                {"label":"Local", "url":"https://shop.localhost:1443"},
                {"label":"dev.example", "issue":"Domain listener unavailable"}
            ])
        );
        own["workspace"]["id"] = json!("sibling");
        assert!(listed(&own).get("addresses").is_none());
    }

    #[test]
    fn a_shared_name_only_reads_and_never_sees_logs_ids_or_paths() {
        let row = |id: &str, project: &str, state: &str, label: &str| {
            json!({
                "workspace": {"id": id, "project_id": project, "label": label, "source": "/src/x"},
                "state": state,
                "git": { "branch": "private", "head": "deadbeef" },
                "source_exists": true,
                "url": format!("https://{label}.localhost:1443"),
                "urls": {"secret": "https://private.localhost:1443"},
                "live": {"endpoints": {"web": {
                    "hostname": format!("{label}.localhost"),
                    "shared_kinds": (match id {
                        "private" => json!({}),
                        "wrong" => json!({"https://other-shop.bob.example.com": "domain"}),
                        _ => json!({format!("https://{label}.alice.example.com"): "domain"}),
                    })
                }}},
                "processes": [{"name": "web", "state": "running", "pid": 7}],
            })
        };
        let snapshot = Mutex::new(Snapshot {
            rows: vec![
                row("abc", "shop", "ready", "shop"),
                row("sib", "shop", "ready", "auth-shop"),
                row("private", "shop", "ready", "hidden-shop"),
                row("wrong", "shop", "ready", "other-shop"),
                row("off", "shop", "stopped", "old-shop"),
                row("xyz", "blog", "ready", "blog"),
            ],
            ..Snapshot::default()
        });
        let actions = Actions::default();
        let shared = |method, path: &str| {
            let mut request = request(method, path, false, "abc");
            request.shared = true;
            request.hostname = "shop.alice.example.com";
            respond(&request, Path::new("/nonexistent"), "", &snapshot, &actions)
        };
        for (method, path) in [
            ("POST", "environments/abc/stop"),
            ("POST", "environments/abc/restart"),
            ("GET", "logs?environment=abc"),
            ("GET", "opens"),
            ("GET", "files/1/mail.html"),
            ("GET", "secret"),
        ] {
            assert_eq!(shared(method, path).status, 403, "{method} {path}");
        }
        assert_eq!(shared("GET", "widget.js").status, 200);
        assert_eq!(shared("GET", "badge.png").status, 200);
        assert_eq!(shared("GET", "").status, 200);
        let listed: Value = serde_json::from_slice(&shared("GET", "environments").body).unwrap();
        let text = listed.to_string();
        assert!(!text.contains("/src/") && !text.contains("pid"), "{text}");
        let rows = listed["environments"].as_array().unwrap();
        for row in rows {
            assert!(row["key"].is_null() && row["manageable"] == false, "{row}");
            assert!(row.get("services").is_none(), "{row}");
            assert!(row.get("addresses").is_none(), "{row}");
            assert!(row.get("git").is_none(), "{row}");
            assert!(row.get("expires_at_unix_ms").is_none());
            assert!(row.get("source_exists").is_none(), "{row}");
            assert_eq!(row["processes"], json!([]), "{row}");
        }
        let names: Vec<_> = rows
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["shop", "auth-shop"], "this project's running ones");
        assert!(rows[0]["url"].is_null() && rows[0]["current"] == true);
        assert_eq!(rows[1]["url"], "https://auth-shop.alice.example.com");
    }

    #[test]
    fn a_lan_name_shows_only_its_own_state_and_never_acts() {
        let snapshot = Mutex::new(Snapshot {
            rows: vec![
                json!({"workspace": {"id": "abc", "project_id": "shop", "label": "shop", "source": "/src/shop"},
                    "state": "ready", "url": "https://shop.localhost:1443",
                    "git": { "branch": "private", "head": "deadbeef" }, "source_exists": true,
                    "live": {"endpoints": {"web": {"failed_http_status": 503, "last_success_unix_ms": 12345}}},
                    "processes": [{"name": "web", "state": "running", "pid": 7}]}),
                json!({"workspace": {"id": "sib", "project_id": "shop", "label": "auth-shop", "source": "/src/auth"},
                    "state": "ready", "url": "https://auth-shop.localhost:1443", "processes": []}),
            ],
            ..Snapshot::default()
        });
        let actions = Actions::default();
        let lan = |method, path: &str| {
            let mut request = request(method, path, false, "abc");
            request.acting = true;
            request.lan = true;
            request.hostname = "shop.local";
            respond(
                &request,
                Path::new("/nonexistent"),
                "https://parcela.localhost:1443",
                &snapshot,
                &actions,
            )
        };
        for (method, path) in [
            ("POST", "environments/abc/stop"),
            ("POST", "environments/abc/restart"),
            ("POST", "environments/abc/start"),
            ("GET", "environments"),
            ("GET", "logs?environment=abc"),
            ("GET", "opens"),
            ("GET", "files/1/mail.html"),
            ("GET", ""),
            ("GET", "unavailable"),
        ] {
            assert_eq!(lan(method, path).status, 403, "{method} {path}");
        }
        assert_eq!(lan("GET", "badge.png").status, 200);
        let script = String::from_utf8(lan("GET", "widget.js").body).unwrap();
        assert!(
            !script.contains("parcela.localhost"),
            "no dashboard address on a LAN name"
        );
        let own: Value = serde_json::from_slice(&lan("GET", "lan").body).unwrap();
        assert_eq!(own, json!({"name": "shop", "state": "ready"}));
        assert!(actions.lock().unwrap().is_empty(), "nothing ran");
    }

    #[test]
    fn own_host_urls_become_paths_that_never_name_another_host() {
        for (url, href) in [
            ("https://shop.localhost:1443/welcome?x=1", "/welcome?x=1"),
            (
                "https://shop.localhost:1443//evil.example/x",
                "/evil.example/x",
            ),
            (
                "https://shop.localhost:1443/\\evil.example/x",
                "/evil.example/x",
            ),
            (
                "https://other.localhost:1443/x",
                "https://other.localhost:1443/x",
            ),
        ] {
            let url = url.to_owned();
            assert_eq!(offer(Target::Url { url }).href, href);
        }
    }
}
