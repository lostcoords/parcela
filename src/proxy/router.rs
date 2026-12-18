//! The proxy's routes: the Caddy configuration for running environments, its private admin
//! socket, and the per-second route leases that expire routes when nobody renews them.
pub(crate) mod lan;
pub(crate) mod serve;
mod service;
use crate::{
    http,
    proxy::devices::COOKIE,
    proxy::frontdoor::FrontDoor,
    state::private::{self, Lock},
    state::registry::{Endpoint, Registry, Session, SessionStatus},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const LEASE_MS: u64 = 5000;
/// How often the proxy renews route leases; a lease outlives four missed renewals.
pub(super) const RENEW: Duration = Duration::from_secs(1);
/// The Parcela release that started a proxy, shown to people.
pub const VERSION: &str = env!("PARCELA_VERSION");
/// What a proxy and the commands that load routes into it must agree on: the proxy's own behavior
/// and the shape of its Caddy configuration. Releases share a running proxy while this matches.
/// Bump it only when that changes.
pub const PROTOCOL: u32 = 15;
/// Paths on app hosts that Parcela answers for that environment instead of the app.
pub const ENVIRONMENT_PATHS: &str = "/_parcela/*";

/// The running proxy: its ownership token, the front door it serves and the release that started
/// it. Unknown fields are ignored, so a newer proxy's record stays readable by older releases.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Router {
    pub token: String,
    pub front_door: FrontDoor,
    pub version: String,
    pub protocol: u32,
}
impl Router {
    pub fn url(&self, host: &str) -> String {
        self.front_door.url(host)
    }
    /// Whether Caddy itself listens on `port`, so no backend may use it.
    pub fn listens_on(&self, port: u16) -> bool {
        self.front_door.https == port
    }
    fn id(&self) -> String {
        format!("parcela-{}", self.token)
    }
}
pub(crate) fn proxy_dir(state: &Path) -> PathBuf {
    state.join("proxy")
}
pub(super) fn socket(state: &Path) -> Result<PathBuf> {
    crate::state::sockets::proxy_admin(state)
}
/// The token in the proxy's record, unverified: a cheap way to notice that a new proxy started.
pub fn recorded_token(state: &Path) -> Option<String> {
    let record: Value = private::read_json(&proxy_dir(state).join("router.json")).ok()?;
    record["token"].as_str().map(str::to_owned)
}

/// The verified running proxy. Fails when none answers on Parcela's private admin socket.
pub fn current(state: &Path) -> Result<Router> {
    let file = proxy_dir(state).join("router.json");
    let record: Value = private::read_json(&file)
        .context("the Parcela proxy is not running; start it with `parcela server start`")?;
    let router: Router = serde_json::from_value(record.clone()).map_err(|_| {
        anyhow::anyhow!(
            "the proxy record {} is from Parcela {}; run `parcela server restart`",
            file.display(),
            record["version"]
        )
    })?;
    ensure!(
        Uuid::parse_str(&router.token).is_ok(),
        "malformed router ownership record"
    );
    verify(state, &router)?;
    Ok(router)
}
/// Protocol 14 owners send complete configurations to proxy-admin.sock.
/// Only use the old address to inspect or stop a previous server.
pub(super) fn recorded_socket(state: &Path, router: &Router) -> Result<PathBuf> {
    let path = socket(state)?;
    if router.protocol < 15 && !path.try_exists()? {
        return Ok(path.with_file_name("proxy-admin.sock"));
    }
    Ok(path)
}

pub(super) fn notify_socket(state: &Path) -> Result<PathBuf> {
    Ok(socket(state)?.with_file_name("route-refresh.sock"))
}

pub(super) fn verify(state: &Path, router: &Router) -> Result<()> {
    let (status, bytes) = http::admin(
        &recorded_socket(state, router)?,
        "GET",
        &format!("/id/{}", router.id()),
        &[],
    )?;
    ensure!(
        status == 200,
        "Caddy ownership token does not match; refusing configuration takeover"
    );
    let object: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        object["@id"] == router.id(),
        "Caddy ownership marker was changed"
    );
    Ok(())
}
/// The owner already published its generation in the registry. A connection
/// requests reconciliation, never sends configuration or arbitrary targets.
/// The token in the acknowledgement fences a restart during the request.
pub fn sync(registry: &Registry, router: &Router) -> Result<()> {
    use std::{io::Read, os::unix::net::UnixStream};
    ensure!(
        router.protocol == PROTOCOL,
        "restart incompatible Parcela server"
    );
    let path = notify_socket(registry.state_path())?;
    crate::state::sockets::verify(&path)?;
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reply = [0; 16];
    stream.read_exact(&mut reply)?;
    ensure!(
        Uuid::from_bytes(reply) == Uuid::parse_str(&router.token)?,
        "server changed during publication"
    );
    Ok(())
}

/// Only the account server renders, loads and leases routes.
pub(super) fn reconcile(registry: &Registry, router: &Router) -> Result<()> {
    let state = registry.state_path();
    let _lock = Lock::wait(&proxy_dir(state).join("updates.lock"))?;
    verify(state, router)?;
    let routes = routes(registry, router)?;
    // Withdrawn routes lose their leases before Caddy changes, and new ones gain theirs only once
    // Caddy serves them, so a published route always answers.
    renew_leases(registry, router, &routes, false)?;
    let mut config = render(registry, router, &routes)?;
    let cached: Option<Value> = private::read_json(&proxy_dir(state).join("loaded.json")).ok();
    // A failed optional listener must not withdraw unrelated routes. Back off briefly
    // before retrying an identical rejection. Only this server retries.
    if let Ok(failed) = FAILED_SHARE.lock()
        && let Some((at, desired, fallback)) = failed.as_ref()
        && at.elapsed() < Duration::from_secs(5)
        && desired == &config
        && cached.as_ref() == Some(fallback)
    {
        return renew_leases(registry, router, &routes, true);
    }
    if cached.as_ref() == Some(&config) {
        return renew_leases(registry, router, &routes, true);
    }
    if let Err(error) = load(state, &config) {
        config = load_available(state, config, cached.as_ref(), error)?;
    }
    private::write_json(&proxy_dir(state).join("loaded.json"), &config)?;
    renew_leases(registry, router, &routes, true)?;
    if let Ok(mut evidence) =
        private::read_json::<super::daemon::ProxyEvidence>(&proxy_dir(state).join("owner.json"))
    {
        ensure!(
            evidence.child.alive() && evidence.router.token == router.token,
            "proxy recovery evidence changed"
        );
        evidence.socket = private::Identity::read(&socket(state)?)?;
        evidence.lan = lan::capture(&routes, &config);
        evidence.serve = serve::capture(state, &routes, &config)?;
        private::write_json(&proxy_dir(state).join("owner.json"), &evidence)?;
    }
    Ok(())
}
/// Caddy rejects the whole update if one new socket cannot bind. Reapply it
/// without new listeners, then recover those that can be opened independently.
fn load_available(
    state: &Path,
    mut config: Value,
    cached: Option<&Value>,
    error: anyhow::Error,
) -> Result<Value> {
    let desired = config.clone();
    // Certificates belong only to the matching Service. A rejected pair
    // must not poison the recovery load for the other listeners.
    let direct = config["apps"]["tls"]["certificates"].take();
    if let Some(tls) = config["apps"]["tls"].as_object_mut() {
        tls.remove("certificates");
    }
    let servers = config["apps"]["http"]["servers"].as_object_mut().unwrap();
    ensure!(servers.len() > 1, error);
    // Keep every existing listener, updating its routes even during a failure.
    // Probe newly requested listeners individually if more than one was added.
    let mut additions = Vec::new();
    servers.retain(|name, server| {
        if name == "https"
            || (!name.starts_with("service-")
                && cached.is_some_and(|old| {
                    old["apps"]["http"]["servers"][name]["listen"] == server["listen"]
                }))
        {
            return true;
        }
        additions.push((name.to_owned(), server.take()));
        false
    });
    ensure!(!additions.is_empty(), error);
    // A post-load TLS probe may have failed after Caddy already applied
    // the candidate. Always restore the fallback, even when it was cached.
    load(state, &config)?;
    if additions.len() > 1 {
        for (name, server) in additions {
            if name.starts_with("service-") {
                config["apps"]["tls"]["certificates"] = direct.clone();
            }
            config["apps"]["http"]["servers"][&name] = server;
            if load(state, &config).is_err() {
                if name.starts_with("service-")
                    && let Some(tls) = config["apps"]["tls"].as_object_mut()
                {
                    tls.remove("certificates");
                }
                config["apps"]["http"]["servers"]
                    .as_object_mut()
                    .unwrap()
                    .remove(&name);
                // The HTTP load may have succeeded before the TLS probe failed.
                // Keep the running listeners identical to the recorded fallback.
                load(state, &config)?;
            }
        }
    }
    crate::paint::Paint::note(&format!(
        "could not load all sharing listeners; retrying: {error:#}"
    ));
    if let Ok(mut failed) = FAILED_SHARE.lock() {
        *failed = Some((Instant::now(), desired, config.clone()));
    }
    Ok(config)
}

/// Loads the registry's routes into the running proxy, if one answers. Whether it did.
pub fn resync(registry: &Registry) -> bool {
    current(registry.state_path()).is_ok_and(|router| sync(registry, &router).is_ok())
}
/// The last configuration whose LAN or domain listener Caddy refused.
static FAILED_SHARE: std::sync::Mutex<Option<(Instant, Value, Value)>> =
    std::sync::Mutex::new(None);

fn load(state: &Path, config: &Value) -> Result<()> {
    let (status, response) = http::admin(
        &socket(state)?,
        "POST",
        "/load",
        &serde_json::to_vec(config)?,
    )?;
    ensure!(
        status == 200,
        "Caddy rejected owned route update: {}",
        String::from_utf8_lossy(&response)
    );
    service::verify_loaded(config)
}

/// Whether the loaded proxy configuration's `server` already listens on `address`.
pub fn listening(state: &Path, server: &str, address: &str) -> bool {
    private::read_json::<Value>(&proxy_dir(state).join("loaded.json")).is_ok_and(|config| {
        let servers = &config["apps"]["http"]["servers"];
        let contains = |key: &str| {
            servers[key]["listen"]
                .as_array()
                .is_some_and(|listen| listen.iter().any(|listened| listened == address))
        };
        // Older proxies used a single domain server.
        contains(server)
            || (server == "lan"
                && address
                    .split_once(':')
                    .is_some_and(|(ip, _)| contains(&format!("lan-{ip}"))))
            || (server == "domain"
                && address
                    .strip_prefix("127.0.0.1:")
                    .is_some_and(|port| contains(&format!("domain-{port}"))))
    })
}

/// Enrollment is distinct from an active route. Start probing mDNS only
/// after Caddy accepted this listener. The final handler stays closed until
/// the foreground publisher owns its per-name lock.
pub(crate) fn lan_enrolled(state: &Path, ip: Ipv4Addr, run: Uuid, host: &str) -> bool {
    lan_loaded(state, ip, run, host, false)
}

pub(crate) fn lan_loaded(state: &Path, ip: Ipv4Addr, run: Uuid, host: &str, active: bool) -> bool {
    let id = format!("lan-{run}-{host}");
    private::read_json::<Value>(&proxy_dir(state).join("loaded.json")).is_ok_and(|config| {
        config["apps"]["http"]["servers"][format!("lan-{ip}")]["routes"]
            .as_array()
            .is_some_and(|routes| {
                routes.iter().any(|r| {
                    r["@id"] == id
                        && r["match"][0]["file"]["root"].as_str().is_some_and(|dir| {
                            let second = crate::proxy::opens::now_unix_ms() / 1000;
                            Path::new(dir).join(second.to_string()).is_file()
                        })
                        && (!active || r["handle"][0]["handler"] == "reverse_proxy")
                })
            })
    })
}

/// Only announce URLs for this run's live, loaded sockets.
pub(crate) fn serve_published(state: &Path, tailnet: &crate::share::Tailnet) -> bool {
    let Some(ingress) = tailnet.ingress else {
        return false;
    };
    let listeners = serve::current(state);
    tailnet.ports.keys().all(|service| {
        crate::state::sockets::serve(state, ingress, service)
            .is_ok_and(|path| listeners.contains_key(&path) && serve::available(&listeners, &path))
    })
}

/// A listening port may belong to other runs. Only advertise the exact
/// hosts whose Caddy routes use this generation's private lease directory.
pub(crate) fn domain_hosts(
    state: &Path,
    domain: &crate::share::Domain,
    session: &Session,
) -> std::collections::BTreeSet<String> {
    let Ok(config) = private::read_json::<Value>(&proxy_dir(state).join("loaded.json")) else {
        return Default::default();
    };
    let servers = &config["apps"]["http"]["servers"];
    let port = domain.port;
    let server = if domain.service.is_some() {
        &servers[format!("service-{port}")]
    } else {
        servers
            .get(format!("domain-{port}"))
            .unwrap_or(&servers["domain"])
    };
    let address = format!("127.0.0.1:{port}");
    if !server["listen"]
        .as_array()
        .is_some_and(|list| list.iter().any(|item| item == address.as_str()))
    {
        return Default::default();
    }
    server["routes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|route| {
            let matcher = &route["match"][0];
            let root = Path::new(matcher["file"]["root"].as_str()?);
            if !root.ends_with(&session.token) {
                return None;
            }
            Some(matcher["host"][0].as_str()?.to_owned())
        })
        .collect()
}

fn lease_directory(state: &Path, router: &Router, session: &Session) -> PathBuf {
    proxy_dir(state)
        .join("leases")
        .join(&router.token)
        .join(&session.token)
}
pub fn route_published(registry: &Registry, router: &Router, session: &Session) -> bool {
    let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
        return false;
    };
    let file =
        lease_directory(registry.state_path(), router, session).join(now.as_secs().to_string());
    std::fs::read(file).is_ok_and(|bytes| bytes == session.token.as_bytes())
}
/// A ready session this proxy may route: its live owner still holds the lock and every endpoint
/// listens inside the recorded supervisor tree. `dials` pairs each endpoint with its address.
struct Route {
    session: Session,
    dials: Vec<(Endpoint, std::net::SocketAddr)>,
    /// The LAN address of a run started with `--lan`.
    lan: Option<crate::share::Share>,
    tailnet: Option<crate::share::Tailnet>,
    /// The front proxy's domains of a run started with `--domain`.
    domains: Vec<crate::share::Domain>,
    /// Services that also take every subdomain of their host.
    wildcard: std::collections::BTreeSet<String>,
}
/// Every routable session, checked once per update with one listener snapshot.
fn routes(registry: &Registry, router: &Router) -> Result<Vec<Route>> {
    let mut candidates = Vec::new();
    for session in registry.sessions()? {
        if session.status != SessionStatus::Ready
            || session.router_token.as_ref() != Some(&router.token)
        {
            continue;
        }
        let path = registry
            .state_path()
            .join("environments")
            .join(&session.environment_id);
        if let Ok(record) = crate::environment::record::Record::read(&path, &session)
            // A frozen owner cannot wind down on time. Do not keep renewing its HTTP routes.
            && !record.expired()
            && record.owner_holds(&path)
        {
            let endpoints = session.endpoints(record.manifest.default_service.as_deref());
            let wildcard = record
                .manifest
                .services
                .iter()
                .filter(|(_, service)| service.wildcard)
                .map(|(name, _)| name.clone())
                .collect();
            candidates.push((
                session,
                record.roots(),
                endpoints,
                record.share.lan.map(|_| record.share.clone()),
                record.share.tailscale.clone(),
                record.share.domains.clone(),
                wildcard,
            ));
        }
    }
    // Inspect all ports once per renewal. The same port and supervisor can have a
    // different listener after an app reload, even between two consecutive renewals.
    let listeners = crate::process::Listeners::inspect(candidates.iter().flat_map(
        |(_, _, endpoints, _, _, _, _)| endpoints.iter().map(|endpoint| endpoint.backend_port),
    ))?;
    let mut routes = Vec::new();
    for (session, roots, endpoints, lan, tailnet, domains, wildcard) in candidates {
        let owned = endpoints.iter().all(|endpoint| {
            listeners
                .owned(endpoint.backend_port, &roots)
                .is_ok_and(|pids| !pids.is_empty())
        });
        if owned {
            let dials = endpoints
                .into_iter()
                .map(|endpoint| {
                    let address = listeners.address(endpoint.backend_port)?;
                    Ok((endpoint, address))
                })
                .collect::<Result<_>>()?;
            routes.push(Route {
                session,
                dials,
                lan,
                tailnet,
                domains,
                wildcard,
            });
        }
    }
    if routes.iter().any(|r| !r.domains.is_empty()) {
        let policy = crate::state::host::Host::current()
            .and_then(|host| crate::share::DomainPolicy::read(&host.sharing));
        // Removed bindings cannot compete with a live route for the same
        // authority. Local, LAN and temporary Serve routes are independent.
        for route in &mut routes {
            route
                .domains
                .retain(|domain| policy.as_ref().is_ok_and(|p| p.allows(domain)));
        }
        withdraw_conflicts(&mut routes);
    }
    Ok(routes)
}

fn withdraw_conflicts(routes: &mut [Route]) {
    // Withdraw both claims instead of using route order to decide access.
    // Keep the environments' other domains and local routes.
    let mut claims = BTreeSet::new();
    let mut tenants = BTreeSet::new();
    let mut conflicts = BTreeSet::new();
    for route in routes.iter() {
        for domain in &route.domains {
            for (endpoint, _) in &route.dials {
                let key = (domain.port, domain.host(&endpoint.hostname));
                if route.wildcard.contains(&endpoint.service) {
                    tenants.insert(key.clone());
                }
                if !claims.insert(key.clone()) {
                    conflicts.insert(key);
                }
            }
        }
    }
    // An exact name under a nested domain can also match a tenant
    // wildcard on this listener. Withdraw both, regardless of pairing mode.
    for (port, host) in claims {
        if let Some((_, parent)) = host.split_once('.')
            && let Some(wildcard) = tenants.get(&(port, parent.to_owned()))
        {
            conflicts.insert(wildcard.clone());
            conflicts.insert((port, host));
        }
    }
    for route in routes {
        route.domains.retain(|domain| {
            route.dials.iter().all(|(endpoint, _)| {
                !conflicts.contains(&(domain.port, domain.host(&endpoint.hostname)))
            })
        });
    }
}
/// Drops expired and withdrawn leases, and with `grant` extends those of the active routes.
fn renew_leases(registry: &Registry, router: &Router, routes: &[Route], grant: bool) -> Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    for session in registry.sessions()? {
        if session.router_token.as_ref() != Some(&router.token) {
            continue;
        }
        let directory = lease_directory(registry.state_path(), router, &session);
        let active = routes
            .iter()
            .any(|route| route.session.token == session.token);
        if active && grant {
            private::directory(&directory)?;
            for tick in now..now + LEASE_MS / 1000 {
                let file = directory.join(tick.to_string());
                if !file.exists() {
                    private::write_bytes(&file, session.token.as_bytes())?;
                }
            }
        }
        if directory.exists() {
            private::existing_directory(&directory)?;
            for entry in std::fs::read_dir(&directory)? {
                let entry = entry?;
                if let Ok(tick) = entry.file_name().to_string_lossy().parse::<u64>()
                    && (!active || tick < now)
                {
                    use std::os::unix::fs::MetadataExt;
                    let metadata = std::fs::symlink_metadata(entry.path())?;
                    ensure!(
                        metadata.is_file() && metadata.mode() & 0o077 == 0,
                        "foreign lease artifact preserved"
                    );
                    ensure!(
                        std::fs::read(entry.path())? == session.token.as_bytes(),
                        "foreign lease artifact preserved"
                    );
                    std::fs::remove_file(entry.path())?;
                }
            }
        }
    }
    Ok(())
}
/// Caddy's `forward_auth` to the device gate on the dashboard socket: a 2xx answer lets the request
/// continue, through a handler that changes nothing, and anything else is what the device sees.
fn paired(dashboard: &str, host: &str) -> Value {
    json!({
        "handler":"reverse_proxy", "upstreams":[{"dial":dashboard}],
        "rewrite":{"method":"GET", "uri":"/_parcela/device"},
        "headers":{"request":{
            "set":{"X-Parcela-Access":["device"], "X-Parcela-Hostname":[host], "X-Parcela-Client":["{http.request.remote.host}"]},
            "delete":["X-Parcela-Environment", "X-Parcela-Action"]}},
        "handle_response":[{"match":{"status_code":[2]}, "routes":[{"handle":[{"handler":"vars"}]}]}]
    })
}

/// Pair to the browser's exact host (including a wildcard tenant) and this
/// owner's generation. Never trust gate headers supplied by the front proxy.
fn domain_gate(dashboard: &str, session: &Session) -> Value {
    let mut gate = paired(dashboard, "{http.request.host}");
    let headers = &mut gate["headers"]["request"];
    headers["set"]["X-Parcela-Access"] = json!(["domain-device"]);
    headers["set"]["X-Parcela-Client"] = json!(["{http.request.client_ip}"]);
    headers["set"]["X-Parcela-Environment"] =
        json!([format!("{}:{}", session.environment_id, session.generation)]);
    headers["delete"] = json!(["X-Parcela-Action"]);
    gate
}

/// The root certificate and how to trust it, on every LAN name before the device gate, so a
/// device can stop the certificate warning before it is paired. These paths are Parcela's there.
fn certificate(dashboard: &str, hosts: &[String]) -> Value {
    json!({"match":[{"host":hosts, "path":CERTIFICATE_PATHS}],
        "handle":[{"handler":"reverse_proxy", "upstreams":[{"dial":dashboard}],
            "headers":{"request":{"set":{"X-Parcela-Access":["certificate"]},
                "delete":["X-Parcela-Environment", "X-Parcela-Hostname", "X-Parcela-Action"]}}}],
        "terminal":true})
}

const CERTIFICATE_PATHS: [&str; 2] = ["/_parcela/certificate", "/_parcela/ca.crt"];

/// Headers through which proxies, Caddy among them, tell an app the client's address.
const CLIENT_ADDRESS_HEADERS: [&str; 9] = [
    "X-Forwarded-For",
    "Forwarded",
    "X-Real-IP",
    "Client-IP",
    "X-Client-IP",
    "True-Client-IP",
    "X-Cluster-Client-IP",
    "CF-Connecting-IP",
    "Fastly-Client-IP",
];

/// The app behind the gate. An approved device is as trusted as this machine, so the app sees a
/// loopback request: Caddy deletes `CLIENT_ADDRESS_HEADERS`, its own and the client's, and keeps
/// `X-Forwarded-Proto` and `X-Forwarded-Host`. The pairing cookie stays between the device and
/// Parcela.
fn lan_handle(address: &std::net::SocketAddr, session: &Session) -> Value {
    json!({
        "handler":"reverse_proxy", "upstreams":[{"dial":address.to_string()}],
        "headers":{"request":{
            "set":{"X-Parcela-Environment":[session.environment_id], "X-Parcela-Generation":[session.generation.to_string()]},
            "delete":CLIENT_ADDRESS_HEADERS,
            "replace":{"Cookie":[without_pairing_cookie()]}}}
    })
}

fn without_pairing_cookie() -> Value {
    json!({"search_regexp":format!("(^|;\\s*){COOKIE}=[^;]*"), "replace":""})
}

/// The only Parcela paths an approved device reaches on a LAN name; every other `/_parcela/`
/// path there is the app's.
const LAN_BADGE_PATHS: [&str; 3] = [
    "/_parcela/widget.js",
    "/_parcela/badge.png",
    "/_parcela/lan",
];

/// The badge's own paths, as `lan` access: the dashboard answers them read-only, with this
/// environment's name and state, and never acts.
fn lan_badge(dashboard: &str, session: &Session, host: &str) -> Value {
    json!({
        "handler":"reverse_proxy", "upstreams":[{"dial":dashboard}],
        "headers":{"request":{
            "set":{"X-Parcela-Environment":[session.environment_id], "X-Parcela-Hostname":[host], "X-Parcela-Access":["lan"]},
            "delete":["X-Parcela-Action"]}}
    })
}

/// A page load on a LAN name through the badge injector, which forwards it to the app as
/// `lan_handle` would: as a loopback request, without the pairing cookie.
fn lan_page_load(injector: &str, address: &std::net::SocketAddr, session: &Session) -> Value {
    json!({
        "handler":"reverse_proxy", "upstreams":[{"dial":injector}],
        "headers":{"request":{
            "set":{
                "X-Parcela-Environment":[session.environment_id],
                "X-Parcela-Generation":[session.generation.to_string()],
                crate::proxy::inject::UPSTREAM_HEADER:[address.to_string()]},
            "delete":CLIENT_ADDRESS_HEADERS,
            "replace":{"Cookie":[without_pairing_cookie()]}}}
    })
}

/// Bring up local HTTPS first. Optional listeners are added by the first sync,
/// which can fall back and retry if a sharing port is taken.
pub(super) fn initial_configuration(registry: &Registry, router: &Router) -> Result<Value> {
    render(registry, router, &[])
}

pub fn configuration(registry: &Registry, router: &Router) -> Result<Value> {
    render(registry, router, &routes(registry, router)?)
}
/// The whole Caddy configuration. Runs started with `--lan` also answer on their
/// LAN address under `.local` names, on a server of their own so LAN clients reach nothing else,
/// and runs started with `--domain` answer their names in plain HTTP on a loopback server, for
/// the person's own front proxy to terminate TLS in front of it.
fn render(registry: &Registry, router: &Router, ready: &[Route]) -> Result<Value> {
    let state = registry.state_path();
    let dashboard = format!(
        "unix/{}",
        crate::state::sockets::dashboard(state)?.display()
    );
    let injector = format!("unix/{}", crate::state::sockets::injector(state)?.display());
    // An unreadable host file never takes routes down; the CLI reports it.
    let badge = router.protocol >= 6
        && crate::state::host::Host::current().map_or(true, |host| host.badge != Some(false));
    let workspaces = registry.list(None)?;
    let mut routes = Vec::new();
    let mut hosts = std::collections::BTreeSet::new();
    for workspace in &workspaces {
        hosts.extend(registry.hosts(&workspace.id)?.into_values());
    }
    if router.protocol >= 4 {
        ensure!(
            !hosts.contains(crate::proxy::dashboard::HOST),
            "{} is reserved for the Parcela dashboard; rename the conflicting environment before starting this proxy",
            crate::proxy::dashboard::HOST
        );
        hosts.insert(crate::proxy::dashboard::HOST.to_owned());
        routes.push(json!({"match":[{"host":[crate::proxy::dashboard::HOST]}], "handle":[{"handler":"reverse_proxy", "upstreams":[{"dial":dashboard.clone()}],
            "headers":{"request":{"delete":["X-Parcela-Environment", "X-Parcela-Hostname", "X-Parcela-Access"]}}}], "terminal":true}));
    }
    let hosts: Vec<_> = hosts.into_iter().collect();
    for host in &hosts {
        crate::project::config::dns_label(
            host.strip_suffix(".localhost")
                .context("invalid owned hostname")?,
        )?;
    }
    let mut tailnet_servers = std::collections::BTreeMap::new();
    let bound = std::cell::LazyCell::new(|| serve::current(state));
    let mut lan_servers = std::collections::BTreeMap::new();
    let mut lan_claims = std::collections::BTreeMap::new();
    for route in ready {
        if let Some(share) = &route.lan {
            for (endpoint, _) in &route.dials {
                *lan_claims
                    .entry((share.lan, share.lan_host(endpoint)))
                    .or_insert(0) += 1;
            }
        }
    }
    let mut lan_hosts = Vec::new();
    let mut wildcards = Vec::new();
    // Separate servers prevent a front proxy on one port from reaching another port's names.
    let mut direct = service::Listener::default();
    let mut domains_by_port = std::collections::BTreeMap::<u16, Vec<Value>>::new();
    for Route {
        session,
        dials,
        lan: lan_address,
        tailnet,
        domains,
        wildcard,
    } in ready
    {
        let workspace = workspaces
            .iter()
            .find(|workspace| workspace.id == session.environment_id)
            .context("session source missing from registry")?;
        let reserved = registry.hosts(&workspace.id)?;
        for (endpoint, address) in dials {
            ensure!(
                reserved.values().any(|host| host == &endpoint.hostname),
                "unreserved service route refused"
            );
            ensure!(
                !router.listens_on(endpoint.backend_port),
                "proxy loop rejected"
            );
            let leased = json!({"root":lease_directory(state, router, session), "try_files":["{time.now.unix}"]});
            let handle = json!([{
                "handler":"reverse_proxy", "upstreams":[{"dial":address.to_string()}],
                "headers":{"request":{"set":{"X-Parcela-Environment":[session.environment_id], "X-Parcela-Generation":[session.generation.to_string()]}}}
            }]);
            // Loopback names reach all of Parcela's own paths, domain names a read-only part of them
            // while the badge is on, and on LAN names they are the app's. Caddy always sets
            // `X-Parcela-Access`, which the dashboard requires.
            let environment = (router.protocol >= 5).then(|| json!([{
                "handler":"reverse_proxy", "upstreams":[{"dial":dashboard}],
                "headers":{"request":{"set":{"X-Parcela-Environment":[session.environment_id], "X-Parcela-Hostname":[endpoint.hostname], "X-Parcela-Access":["local"]}}}
            }]));
            let mut matched = vec![endpoint.hostname.clone()];
            if wildcard.contains(&endpoint.service) {
                // Subdomains of an environment's host are never another environment's: those
                // join their labels with hyphens, `api-shop.localhost`.
                let tenants = format!("*.{}", endpoint.hostname);
                matched.push(tenants.clone());
                wildcards.push(tenants);
            }
            // A stopped tab waits for this exact loopback service lease. Never
            // poll the app with the user's path, cookies or query string.
            if router.protocol >= 14 {
                routes.push(json!({
                    "match":[{"host":matched, "path":["/_parcela/unavailable"], "method":["HEAD"], "file":leased}],
                    "handle":[{"handler":"static_response","status_code":204,
                        "headers":{"Cache-Control":["no-store"]}}],
                    "terminal":true
                }));
            }
            if let Some(environment) = environment {
                routes.push(json!({"match":[{"host":matched, "path":[ENVIRONMENT_PATHS], "file":leased}], "handle":environment, "terminal": true}));
            }
            // Only top-level page loads take this detour: assets, API calls, WebSockets and frames
            // reach the app directly, and clients that send no fetch metadata see it untouched.
            let page_load = |matched: &[String]| {
                json!({"match":[{"host":matched, "method":["GET"], "header":{"Sec-Fetch-Dest":["document"]}, "file":leased}],
                    "handle":[{"handler":"reverse_proxy", "upstreams":[{"dial":injector}],
                        "headers":{"request":{"set":{
                            "X-Parcela-Environment":[session.environment_id],
                            "X-Parcela-Generation":[session.generation.to_string()],
                            crate::proxy::inject::UPSTREAM_HEADER:[address.to_string()]}}}}],
                    "terminal": true})
            };
            if badge {
                routes.push(page_load(&matched));
            }
            routes.push(json!({"@id": format!("run-{}-{}", session.token, endpoint.service), "match":[{"host":matched, "file":leased}], "handle":handle, "terminal": true}));
            if let Some(share) = lan_address
                && let (Some(ip), Some(run)) = (share.lan, share.lan_run)
                && let Some(listener) = share.lan_listener(state, router.front_door.https)
                && let Some(host) = share.lan_names.get(&endpoint.service)
                && lan_claims.get(&(Some(ip), host.clone())) == Some(&1)
                && router.protocol >= PROTOCOL
            {
                let (bound, lan_routes) = lan_servers
                    .entry(ip)
                    .or_insert_with(|| (listener.clone(), Vec::new()));
                if *bound == listener {
                    let begin = lan_routes.len();
                    let id = format!("lan-{run}-{host}");
                    if share.lan_claimed(state, host) {
                        let mut gate = paired(&dashboard, host);
                        let headers = &mut gate["headers"]["request"];
                        let mode = if share.lan_relay { "relay" } else { "direct" };
                        headers["set"]["X-Parcela-Environment"] = json!([format!(
                            "{}:{}:{mode}",
                            session.environment_id, endpoint.service
                        )]);
                        headers["delete"] = json!(["X-Parcela-Action"]);
                        if share.lan_relay {
                            headers["set"]["X-Parcela-Client"] = json!(["unavailable"]);
                        }
                        let mut cert = certificate(&dashboard, std::slice::from_ref(host));
                        cert["match"][0]["file"] = leased.clone();
                        lan_routes.push(cert);
                        let cookies = json!({"handler":"headers","response":{"replace":{"Set-Cookie":[{"search_regexp":"(?i)^\\s*(?:__host-)?parcela_device=.*$","replace":""}]},"deferred":true}});
                        if badge {
                            lan_routes.push(json!({"match":[{"host":[host], "path":LAN_BADGE_PATHS, "file":leased}],
                                "handle":[gate,lan_badge(&dashboard,session,host)],"terminal":true}));
                            lan_routes.push(json!({"match":[{"host":[host],"method":["GET"],"header":{"Sec-Fetch-Dest":["document"]},"file":leased}],
                                "handle":[gate,cookies,lan_page_load(&injector,address,session)],"terminal":true}));
                        }
                        lan_routes.push(json!({"@id":id,"match":[{"host":[host],"file":leased}],
                            "handle":[gate,cookies,lan_handle(address,session)],"terminal":true}));
                    } else {
                        lan_routes.push(json!({"@id":id,"match":[{"host":[host],"file":leased}],
                            "handle":[{"handler":"static_response","status_code":503}],"terminal":true}));
                    }
                    let external = share.lan_port.unwrap_or(router.front_door.https);
                    for route in &mut lan_routes[begin..] {
                        route["match"][0]["header"]["Host"] =
                            json!([host, format!("{host}:{external}")]);
                    }
                    lan_hosts.push(host.clone());
                }
            }
            // Serve targets this private socket, never the backend directly.
            // An unready run has no socket. If Caddy outlives its owner,
            // the same expiring lease used on loopback still guards the app.
            if router.protocol >= 13
                && let Some(tailnet) = tailnet
                && let Some(ingress) = tailnet.ingress
                && let Some(port) = tailnet.ports.get(&endpoint.service)
                && let Ok(path) = crate::state::sockets::serve(state, ingress, &endpoint.service)
                && serve::available(&bound, &path)
            {
                let name = serve::name(session, &endpoint.service);
                // tailscaled uses Host: localhost for unix: targets, passing
                // the browser authority in X-Forwarded-Host. Match it against
                // this service's assigned port and restore the canonical Host.
                let authority = format!("{}:{port}", tailnet.host);
                let hosts = if *port == 443 {
                    vec![tailnet.host.clone(), authority]
                } else {
                    vec![authority]
                };
                let mut backend = handle.clone();
                backend[0]["headers"]["request"]["set"]["Host"] = json!([hosts[0]]);
                backend[0]["headers"]["request"]["set"]["X-Forwarded-Host"] = json!([hosts[0]]);
                backend[0]["headers"]["request"]["replace"] = json!({"Cookie":[
                    without_pairing_cookie(),
                    {"search_regexp":format!("(^|;\\s*){}=[^;]*", super::devices::DOMAIN_COOKIE), "replace":""}
                ]});
                tailnet_servers.insert(name, json!({
                    "listen":[serve::address(&path)],
                    "protocols":["h1"], "trusted_proxies_unix":true,
                    "automatic_https":{"disable":true},
                    "routes":[
                        {"match":[{"host":["localhost"], "header":{
                            "X-Forwarded-Host":hosts, "X-Forwarded-Proto":["https"]
                        }, "file":leased}], "handle":backend, "terminal":true},
                        {"handle":[{"handler":"static_response", "status_code":503}], "terminal":true}
                    ]
                }));
            }
            for domain in domains {
                if domain.paired && router.protocol < 12 {
                    continue;
                }
                let host = domain.host(&endpoint.hostname);
                let mut matched = vec![host.clone()];
                if wildcard.contains(&endpoint.service) {
                    matched.push(format!("*.{host}"));
                }
                let domain_routes = if let Some(binding) = &domain.service {
                    if wildcard.contains(&endpoint.service) || router.protocol < 15 {
                        continue;
                    }
                    direct.add(binding, &host)?
                } else {
                    domains_by_port.entry(domain.port).or_default()
                };
                let first = domain_routes.len();
                if badge {
                    domain_routes.push(json!({"match":[{"host":matched, "path":[ENVIRONMENT_PATHS], "file":leased}],
                        "handle":[{"handler":"reverse_proxy", "upstreams":[{"dial":dashboard}],
                            "headers":{"request":{"set":{
                                "X-Parcela-Environment":[session.environment_id],
                                "X-Parcela-Hostname":[host],
                                "X-Parcela-Access":["shared"]}}}}],
                        "terminal": true}));
                    domain_routes.push(page_load(&matched));
                }
                domain_routes.push(json!({"match":[{"host":matched, "file":leased}], "handle":handle, "terminal": true}));
                for route in &mut domain_routes[first..] {
                    // Strip the private cookie even after a restart without
                    // pairing. Protect every path, including assets and upgrades.
                    let handlers = route["handle"].as_array_mut().expect("domain handlers");
                    // Only our own unmatched route may signal a miss to the front proxy.
                    handlers[0]["headers"]["response"]["delete"] = json!(["X-Parcela-Route"]);
                    handlers[0]["headers"]["response"]["replace"] = json!({"Set-Cookie":[{"search_regexp":r"(?i)^\s*(?:__host-)?parcela_device=.*$","replace":""}]});
                    handlers[0]["headers"]["request"]["replace"] = json!({"Cookie":[{
                        "search_regexp":format!("(^|;\\s*){}=[^;]*", super::devices::DOMAIN_COOKIE),
                        "replace":""
                    },without_pairing_cookie()]});
                    if domain.paired {
                        handlers.insert(0, domain_gate(&dashboard, session));
                    }
                    if domain.service.is_some() {
                        service::protect(route, &host);
                    }
                }
            }
        }
    }
    // Past the leased routes, so these answer only while nothing is serving the name: a page load
    // gets a page that can start the environment, and everything else the plain 503 below.
    if router.protocol >= 7 {
        for workspace in &workspaces {
            for host in registry.hosts(&workspace.id)?.into_values() {
                let handle = json!({
                    "handler":"reverse_proxy", "upstreams":[{"dial":dashboard}],
                    "headers":{"request":{"set":{"X-Parcela-Environment":[workspace.id], "X-Parcela-Hostname":[host], "X-Parcela-Access":["local"]}}}
                });
                routes.push(json!({"match":[{"host":[host], "path":[ENVIRONMENT_PATHS]}], "handle":[handle], "terminal":true}));
                routes.push(json!({"match":[{"host":[host], "method":["GET"], "header":{"Sec-Fetch-Dest":["document"]}}],
                    "handle":[{"handler":"rewrite", "uri":"/_parcela/unavailable"}, handle], "terminal":true}));
            }
        }
    }
    if !hosts.is_empty() {
        routes.push(json!({"match":[{"host":hosts}], "handle":[{"handler":"static_response","status_code":503,"body":"Parcela environment unavailable\n"}], "terminal":true}));
    }
    routes.push(json!({"@id":router.id(), "handle":[{"handler":"static_response", "status_code":404, "body":"No ready Parcela route\n"}], "terminal":true}));
    let https_port = router.front_door.https;
    // Plain HTTP on the HTTPS port, including port 80 through the macOS relay, gets a 308 to
    // https:// with the same host and path.
    let wrappers = json!([{"wrapper":"http_redirect"}, {"wrapper":"tls"}]);
    let mut servers = json!({
        "https":{"listen":[format!("127.0.0.1:{https_port}")], "protocols":["h1","h2"],
            "listener_wrappers":wrappers, "tls_connection_policies":[{}], "automatic_https":{"disable_redirects":true}, "routes":routes}
    });
    for (name, server) in tailnet_servers {
        servers[name] = server;
    }
    for (ip, (listener, mut lan_routes)) in lan_servers {
        let allowed: BTreeSet<_> = lan_routes
            .iter()
            .filter_map(|r| r["match"][0]["host"][0].as_str().map(str::to_owned))
            .collect();
        lan_routes.push(json!({"handle":[{"handler":"static_response", "status_code":404, "body":"No shared Parcela route\n"}], "terminal":true}));
        servers[format!("lan-{ip}")] = json!({"listen":[listener], "protocols":["h1","h2"],
            "strict_sni_host":true,"listener_wrappers":wrappers, "tls_connection_policies":[{"match":{"sni":allowed}}], "automatic_https":{"disable_redirects":true}, "routes":lan_routes});
    }
    for (port, mut domain_routes) in domains_by_port {
        domain_routes.push(json!({"handle":[{"handler":"static_response","headers":{"X-Parcela-Route":["missing"]},"status_code":404, "body":"No shared Parcela route\n"}], "terminal":true}));
        // The front proxy is the client here, so its X-Forwarded-Proto and -Host reach the app,
        // which then builds https:// links to the name the browser asked for.
        servers[format!("domain-{port}")] = json!({"listen":[format!("127.0.0.1:{port}")], "protocols":["h1"],
            "trusted_proxies":{"source":"static", "ranges":["127.0.0.1/32", "::1/128"]},
            "automatic_https":{"disable":true}, "routes":domain_routes});
    }
    let http_app = json!({"https_port": https_port, "servers": servers});
    let mut config = json!({
        "admin":{"listen":format!("unix/{}", socket(state)?.display()), "config":{"persist":false}},
        // At info, Caddy logs every request Parcela makes to its admin API.
        "logging":{"logs":{"default":{"level":"WARN"}}},
        "storage":{"module":"file_system", "root":proxy_dir(state).join("data")},
        "apps":{
            "pki":{"certificate_authorities":{"local":{"install_trust":false}}},
            "http":http_app
        }
    });
    if !hosts.is_empty() {
        let subjects: Vec<_> = hosts.iter().chain(&lan_hosts).chain(&wildcards).collect();
        config["apps"]["tls"] = json!({"automation":{"policies":[{"subjects":subjects, "issuers":[{"module":"internal"}]}]}});
    }
    direct.install(&mut config, state);
    Ok(config)
}

/// A concurrent fork can retain a duplicate of this test's listener until
/// exec. Establish that the kernel actually refuses connections before
/// testing that a single cleanup pass removes a dead socket.
#[cfg(test)]
fn close_fixture(listener: std::os::unix::net::UnixListener) {
    use std::{io::ErrorKind, os::unix::net::UnixStream};
    let addr = listener.local_addr().unwrap();
    let path = addr.as_pathname().unwrap();
    drop(listener);
    for _ in 0..50 {
        match UnixStream::connect(path) {
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => return,
            Err(e) => panic!("unexpected socket probe error: {e}"),
            Ok(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
    panic!(
        "test listener still accepting connections: {}",
        path.display()
    );
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn lan_names_serve_the_certificate_before_the_gate_and_nothing_else() {
        let route = super::certificate("unix//tmp/dashboard.sock", &["shop.local".into()]);
        assert_eq!(
            route["match"],
            json!([{"host":["shop.local"], "path":["/_parcela/certificate", "/_parcela/ca.crt"]}])
        );
        let proxy = &route["handle"][0];
        assert_eq!(
            proxy["headers"]["request"]["set"]["X-Parcela-Access"][0],
            "certificate"
        );
        assert!(proxy.get("handle_response").is_none());
        assert_eq!(route["terminal"], true);
    }

    #[test]
    fn a_lan_name_asks_the_device_gate_and_only_a_2xx_continues() {
        let gate = super::paired("unix//tmp/dashboard.sock", "shop.local");
        assert_eq!(gate["upstreams"][0]["dial"], "unix//tmp/dashboard.sock");
        assert_eq!(gate["rewrite"]["uri"], "/_parcela/device");
        let set = &gate["headers"]["request"]["set"];
        assert_eq!(set["X-Parcela-Access"][0], "device");
        assert_eq!(set["X-Parcela-Hostname"][0], "shop.local");
        assert_eq!(
            gate["headers"]["request"]["delete"],
            json!(["X-Parcela-Environment", "X-Parcela-Action"])
        );
        let pass = &gate["handle_response"][0];
        assert_eq!(pass["match"]["status_code"], json!([2]));
        assert_eq!(pass["routes"], json!([{"handle": [{"handler": "vars"}]}]));
    }

    fn session() -> super::Session {
        super::Session {
            environment_id: "abc".into(),
            token: "t".into(),
            router_token: None,
            generation: 3,
            backend_port: None,
            status: crate::state::registry::SessionStatus::Ready,
            kind: "run".into(),
            public_url: None,
            endpoints: Vec::new(),
            ports: Default::default(),
        }
    }

    #[test]
    fn tenant_conflicts_withdraw_both_domains_only_on_the_same_listener() {
        let route = |label: &str, name: &str, port: u16, wildcard: bool| super::Route {
            session: session(),
            dials: vec![(
                super::Endpoint {
                    service: "web".into(),
                    hostname: format!("{label}.localhost"),
                    backend_port: 4000,
                    public_url: format!("https://{label}.localhost"),
                },
                "127.0.0.1:4000".parse().unwrap(),
            )],
            lan: None,
            tailnet: None,
            domains: vec![crate::share::Domain {
                service: None,
                binding_path: None,
                name: name.into(),
                port,
                prefix: None,
                paired: !wildcard,
            }],
            wildcard: if wildcard {
                ["web".into()].into()
            } else {
                Default::default()
            },
        };
        for reverse in [true, false] {
            let mut routes = [
                route("shop", "dev.test", 1480, true),
                route("alice", "shop.dev.test", 1480, false),
                route("bob", "shop.dev.test", 1481, false),
                route("other", "dev.test", 1480, false),
                route("carol", "other.dev.test", 1480, false),
            ];
            if reverse {
                routes.swap(0, 1);
            }
            super::withdraw_conflicts(&mut routes);
            assert!(routes[..2].iter().all(|r| r.domains.is_empty()));
            assert!(routes[2..].iter().all(|r| r.domains.len() == 1));
        }
    }

    #[test]
    fn an_approved_device_reaches_the_app_as_a_loopback_request() {
        let session = session();
        let app = "127.0.0.1:4000".parse().unwrap();
        for handle in [
            super::lan_handle(&app, &session),
            super::lan_page_load("unix//tmp/inject.sock", &app, &session),
        ] {
            let request = &handle["headers"]["request"];
            let deleted = request["delete"].as_array().unwrap();
            for name in ["X-Forwarded-For", "Forwarded", "X-Real-IP"] {
                assert!(deleted.contains(&json!(name)), "{name}");
            }
            for kept in ["X-Forwarded-Proto", "X-Forwarded-Host"] {
                assert!(!deleted.contains(&json!(kept)), "{kept}");
            }
            assert_eq!(request["replace"]["Cookie"][0]["replace"], "");
        }
    }
}
