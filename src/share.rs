//! Opening a run beyond this machine, only when `up` asks: `.local` names on the LAN through
//! Caddy, `tailscale serve` on the tailnet, and names under the person's own domain for a front
//! proxy they run. Publishers are processes of the run's graph, so they stop with it.
pub mod lan;
pub mod service;
pub mod status;
use crate::environment::supervisor::Program;
use crate::{process::on_path, project::config::Manifest, state::registry::Endpoint};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::Path,
    process::Command,
    time::Duration,
};

/// What `up --lan`, `up --tailscale` and `up --domain` asked for.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub lan: bool,
    /// The address for `--lan` instead of the detected one.
    pub lan_ip: Option<Ipv4Addr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_alias: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lan_relay: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_interface: Option<String>,
    pub tailscale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_socket: Option<String>,
    /// A login restore must find the same Tailscale device at the recorded socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_node_id: Option<String>,
    pub domains: Vec<String>,
    /// The loopback port for `--domain` instead of [`DOMAIN_PORT`].
    pub domain_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<std::path::PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_service: Option<service::Binding>,
    pub pair_domains: bool,
}

impl Request {
    /// Check choices that do not require a live interface or listener.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.domain_port.is_none() || !self.domains.is_empty(),
            "--domain-port requires --domain or a saved domain enabled for this checkout"
        );
        if self.service.is_some() || self.pinned_service.is_some() {
            self.domain_routes()?;
        }
        if let Some(ip) = self.lan_ip {
            ensure!(
                private_network(ip),
                "--lan-ip requires a private or link-local address"
            );
        }
        Ok(())
    }

    /// Caddy routes every domain by hostname. Case and a trailing dot do not
    /// make another route. This step never probes addresses or starts a proxy.
    pub fn domain_names(&self) -> Result<Vec<String>> {
        let names: BTreeSet<_> = self
            .domains
            .iter()
            .map(|name| domain_name(name))
            .collect::<Result<_>>()?;
        Ok(names.into_iter().collect())
    }

    /// Construct the exact hostname policy used by both startup and dry runs.
    pub fn domain_routes(&self) -> Result<Vec<Domain>> {
        let names = self.domain_names()?;
        let service = self
            .service
            .as_deref()
            .map(service::Binding::read)
            .transpose()?;
        if let Some(binding) = &service {
            ensure!(
                names.as_slice() == std::slice::from_ref(&binding.domain)
                    && self.domain_port.is_none(),
                "sharing.service only accepts --domain {} without --domain-port",
                binding.domain
            );
        }
        ensure!(
            self.pinned_service.is_none() || self.pinned_service == service,
            "Service binding changed. Select sharing explicitly"
        );
        Ok(names
            .into_iter()
            .map(|name| Domain {
                name,
                port: service
                    .as_ref()
                    .map_or(self.domain_port.unwrap_or(DOMAIN_PORT), |b| b.tls_port),
                service: service.clone(),
                binding_path: self.service.clone(),
                prefix: None,
                paired: self.pair_domains,
            })
            .collect())
    }

    pub fn any(&self) -> bool {
        self.lan || self.lan_ip.is_some() || self.tailscale || !self.domains.is_empty()
    }
}

/// How one run is shared, recorded with the run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Share {
    /// The LAN address the `.local` names point at. Caddy also listens there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan: Option<Ipv4Addr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_alias: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lan_relay: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_interface: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub lan_names: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_run: Option<uuid::Uuid>,
    /// The port other devices reach on that address: 443 when the LAN redirect sends it to this
    /// proxy on that address's interface, else the proxy's own port, where Caddy listens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_port: Option<u16>,
    /// Legacy publisher path. Never replay an unscoped announcement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mdns: Option<String>,
    /// The tailscale binary, selected daemon and published endpoint identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale: Option<Tailnet>,
    /// Runs saved by 0.7 record one `domain`.
    #[serde(
        default,
        alias = "domain",
        deserialize_with = "one_or_many",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub domains: Vec<Domain>,
}

fn one_or_many<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<Domain>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(Domain),
        Many(Vec<Domain>),
    }
    Ok(match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(domain) => vec![domain],
        OneOrMany::Many(domains) => domains,
    })
}

/// A loopback route under a custom suffix. The front proxy owns TLS for
/// HTTP bridges. A Service carries raw TLS to the account listener.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Domain {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<service::Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_path: Option<std::path::PathBuf>,
    pub name: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    // Read old owner records so down can clean up. Never issue or recover these names.
    pub prefix: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paired: bool,
}

/// Resolve the operator file once per reconciliation so all routes see
/// the same binding, even when an operator changes it during a reload.
/// Failure to read a configured binding never enables HTTP delivery.
pub(crate) struct DomainPolicy(Option<(std::path::PathBuf, service::Binding)>);

impl DomainPolicy {
    pub(crate) fn read(settings: &crate::state::host::Sharing) -> Result<Self> {
        Ok(Self(match &settings.service {
            Some(path) => Some((path.clone(), service::Binding::read(path)?)),
            None => None,
        }))
    }

    pub(crate) fn allows(&self, domain: &Domain) -> bool {
        domain.prefix.is_none()
            && match (&self.0, &domain.binding_path, &domain.service) {
                (None, None, None) => true,
                (Some((path, active)), Some(saved_path), Some(saved)) => {
                    saved_path == path
                        && saved == active
                        && domain.port == saved.tls_port
                        && domain.name == saved.domain
                }
                _ => false,
            }
    }
}

impl Domain {
    pub(crate) fn matches_policy(&self, settings: &crate::state::host::Sharing) -> bool {
        DomainPolicy::read(settings).is_ok_and(|policy| policy.allows(self))
    }
    /// Keep the entire name inside the front proxy's one-label wildcard.
    pub fn host(&self, hostname: &str) -> String {
        let label = hostname.trim_end_matches(".localhost");
        match &self.prefix {
            Some(prefix) => format!("{prefix}--{label}.{}", self.name),
            None => format!("{label}.{}", self.name),
        }
    }

    pub fn checked_host(&self, hostname: &str) -> Result<String> {
        let host = self.host(hostname);
        ensure!(
            host.len() <= 253 && host.split('.').next().unwrap_or_default().len() <= 63,
            "shared hostname {host} exceeds DNS limits. Use a shorter --name or domain"
        );
        Ok(host)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tailnet {
    pub binary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// Private Serve targets belong to one generation. Pre-lease runs
    /// omitted this field and cannot safely be adopted for publication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingress: Option<uuid::Uuid>,
    pub host: String,
    /// The tailnet HTTPS port of each service.
    pub ports: BTreeMap<String, u16>,
}

/// The publisher, independent of what the hostname happens to look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteKind {
    Lan,
    Tailscale,
    Domain,
    PairedDomain,
}

/// Processes Parcela adds to the graph start with this, so no project service may.
const PREFIX: &str = "parcela-";
const TAILNET_PORTS: [u16; 9] = [443, 8443, 8444, 8445, 8446, 8447, 8448, 8449, 8450];
/// Where Caddy answers `--domain` names, so a front proxy can be configured once.
pub const DOMAIN_PORT: u16 = 1480;
/// Environment settings that share a run. Processes that outlive or act beyond one run remove them.
pub const VARIABLES: [&str; 4] = [
    "PARCELA_LAN",
    "PARCELA_TAILSCALE",
    "PARCELA_DOMAIN",
    "PARCELA_DOMAIN_PORT",
];

impl Share {
    /// Replaying a domain must preserve its account namespace and browser
    /// access policy. Neither is a CLI flag, and account settings can change
    /// between starting a run and recovering it.
    pub(crate) fn check_restore(&self, sharing: &crate::state::host::Sharing) -> Result<()> {
        self.check_policy(sharing, false)
    }

    fn check_policy(&self, sharing: &crate::state::host::Sharing, restarting: bool) -> Result<()> {
        if let Some(ip) = self.lan {
            ensure!(
                self.lan_interface.is_some()
                    && self.lan_alias == sharing.lan_alias
                    && self.lan_relay == sharing.lan_relay.unwrap_or(false)
                    && sharing.lan_ip.is_none_or(|configured| configured == ip),
                "LAN sharing settings changed. Restart with explicit sharing options"
            );
        }
        let paired = sharing.pair_domains.unwrap_or(false);
        if let Some(tailnet) = &self.tailscale {
            tailnet.check_daemon(sharing.tailscale_socket.as_deref())?;
        }
        ensure!(
            self.domains
                .iter()
                .all(|domain| domain.matches_policy(sharing)
                    && (domain.paired == paired || (restarting && paired))),
            "domain naming or pairing changed since this run started. Run `parcela restart` with your intended sharing options"
        );
        Ok(())
    }

    pub(crate) fn check_recovery(&self) -> Result<()> {
        ensure!(
            self.tailscale
                .as_ref()
                .is_none_or(|tailnet| tailnet.ingress.is_some()),
            "previous Tailscale run used a direct backend. Run `parcela down`, then start again to enable route leases"
        );
        if !self.is_empty() {
            self.check_restore(&crate::state::host::Host::current()?.sharing)?;
        }
        Ok(())
    }

    /// Reuse the exact approved transports, including grants that are temporarily
    /// unavailable. DNS suffixes and the list of currently live URLs cannot prove this.
    pub fn check_reuse(&self, requested: &Request) -> Result<()> {
        let expected = requested.domain_routes()?;
        if let Some(tailnet) = &self.tailscale {
            tailnet.check_daemon(requested.tailscale_socket.as_deref())?;
        }

        ensure!(
            self.lan.is_some() == (requested.lan || requested.lan_ip.is_some())
                && requested.lan_alias == self.lan_alias
                && requested.lan_relay == self.lan_relay
                && requested.lan_ip.is_none_or(|ip| self.lan == Some(ip))
                && self.tailscale.is_some() == requested.tailscale
                && self.domains.len() == expected.len()
                && self.domains.iter().all(|d| expected.contains(d)),
            "the existing run has different sharing settings. Check `parcela status --current` and use `parcela restart --no-share` or restart with the desired sharing flags"
        );
        Ok(())
    }

    /// Pin active transports and addresses on a plain restart. New account
    /// defaults must never publish a running private environment. A stricter
    /// browser gate applies immediately to the new generation.
    pub fn restart_request(&self, sharing: &crate::state::host::Sharing) -> Result<Request> {
        let mut request = self.saved_request();
        request.pair_domains = !request.domains.is_empty() && sharing.pair_domains == Some(true);
        self.check_policy(sharing, true)?;
        Ok(request)
    }

    pub(crate) fn saved_request(&self) -> Request {
        let domain = self.domains.first();
        Request {
            lan: self.lan.is_some(),
            lan_ip: self.lan,
            lan_alias: self.lan_alias.clone(),
            lan_relay: self.lan_relay,
            lan_interface: self.lan_interface.clone(),
            tailscale: self.tailscale.is_some(),
            tailscale_socket: self.tailscale.as_ref().and_then(|t| t.socket.clone()),
            tailscale_node_id: self.tailscale.as_ref().and_then(|t| t.node_id.clone()),
            domains: self
                .domains
                .iter()
                .map(|domain| domain.name.clone())
                .collect(),
            domain_port: domain.filter(|d| d.service.is_none()).map(|d| d.port),
            service: domain.and_then(|d| d.binding_path.clone()),
            pinned_service: domain.and_then(|d| d.service.clone()),
            pair_domains: domain.is_some_and(|domain| domain.paired),
        }
    }

    /// Check the request can be met now and choose addresses and ports for `endpoints`.
    pub fn plan(
        state: &Path,
        request: &Request,
        endpoints: &[Endpoint],
        https_port: u16,
    ) -> Result<Self> {
        let mut share = Self::default();
        if request.lan || request.lan_ip.is_some() {
            let ip = match request.lan_ip {
                Some(ip) => {
                    ensure!(
                        present(ip),
                        "--lan-ip {ip}: no network interface has that address"
                    );
                    ip
                }
                None => lan_address()?,
            };
            ensure!(
                private_network(ip),
                "{ip} is a public address; --lan only serves a private network"
            );
            share.plan_lan(state, request, ip, endpoints, https_port)?;
        }
        if request.tailscale {
            let binary = on_path("tailscale").context(
                "--tailscale needs the tailscale CLI on PATH: https://tailscale.com/download",
            )?;
            share.tailscale = Some(Tailnet::plan(&binary, request, endpoints)?);
        }
        if !request.domains.is_empty() {
            share.domains = request.domain_routes()?;
            let port = share.domains.first().context("missing domain")?.port;
            ensure!(
                port != https_port,
                "--domain-port {port} is the proxy's HTTPS port; pick another"
            );
            if request.service.is_none() {
                probe_domain(state, port)?;
            }
            for domain in &share.domains {
                for endpoint in endpoints {
                    domain.checked_host(&endpoint.hostname)?;
                }
            }
        }
        Ok(share)
    }

    pub fn is_empty(&self) -> bool {
        self.lan.is_none() && self.tailscale.is_none() && self.domains.is_empty()
    }

    /// The owner keeps the requested domains so the proxy can retry. Advertise only
    /// the routes that made it into Caddy's active configuration.
    pub(crate) fn published(
        &self,
        state: &Path,
        leased: bool,
        session: &crate::state::registry::Session,
        endpoints: &[Endpoint],
    ) -> (Self, Vec<Domain>) {
        let mut active = self.clone();
        if let Some(ip) = self.lan {
            active.lan_names.retain(|_, host| {
                leased
                    && self.lan_claimed(state, host)
                    && self.lan_run.is_some_and(|run| {
                        crate::proxy::router::lan_loaded(state, ip, run, host, true)
                    })
            });
            if active.lan_names.is_empty() {
                active.lan = None;
            }
        }
        if let Some(tailnet) = &self.tailscale
            && !(leased && crate::proxy::router::serve_published(state, tailnet))
        {
            active.tailscale = None;
        }
        let (published, missing) = active.domains.into_iter().partition(|domain| {
            if !leased {
                return false;
            }
            let hosts = crate::proxy::router::domain_hosts(state, domain, session);
            endpoints
                .iter()
                .all(|endpoint| hosts.contains(&domain.host(&endpoint.hostname)))
        });
        active.domains = published;
        (active, missing)
    }

    /// The URLs other devices use for `endpoint`.
    pub fn urls(&self, endpoint: &Endpoint) -> Vec<String> {
        self.routes(endpoint)
            .into_iter()
            .map(|(url, _)| url)
            .collect()
    }

    pub(crate) fn routes(&self, endpoint: &Endpoint) -> Vec<(String, RouteKind)> {
        let mut routes = Vec::new();
        if self.lan.is_some()
            && (self.lan_names.contains_key(&endpoint.service) || self.lan_names.is_empty())
        {
            let host = self.lan_host(endpoint);
            let url = match self.lan_port {
                Some(443) => format!("https://{host}"),
                Some(port) => format!("https://{host}:{port}"),
                None => endpoint.public_url.replacen(&endpoint.hostname, &host, 1),
            };
            routes.push((url, RouteKind::Lan));
        }
        if let Some(tailnet) = &self.tailscale
            && let Some(port) = tailnet.ports.get(&endpoint.service)
        {
            let url = match port {
                443 => format!("https://{}", tailnet.host),
                port => format!("https://{}:{port}", tailnet.host),
            };
            routes.push((url, RouteKind::Tailscale));
        }
        for domain in &self.domains {
            routes.push((
                format!("https://{}", domain.host(&endpoint.hostname)),
                if domain.paired {
                    RouteKind::PairedDomain
                } else {
                    RouteKind::Domain
                },
            ));
        }
        routes
    }

    /// `PARCELA_SHARE_HOSTS`: every hostname other devices send, for a dev server's host check.
    pub fn hosts(&self, endpoints: &[Endpoint]) -> String {
        let mut hosts = Vec::new();
        if self.lan.is_some() {
            hosts.extend(endpoints.iter().map(|endpoint| self.lan_host(endpoint)));
        }
        if let Some(tailnet) = &self.tailscale {
            hosts.push(tailnet.host.clone());
        }
        for domain in &self.domains {
            hosts.extend(
                endpoints
                    .iter()
                    .map(|endpoint| domain.host(&endpoint.hostname)),
            );
        }
        hosts.join(",")
    }

    /// The publisher processes to add to the graph, by name.
    pub fn processes(
        &self,
        state: &Path,
        manifest: &Manifest,
        endpoints: &[Endpoint],
        _https_port: u16,
    ) -> Result<BTreeMap<String, Program>> {
        let mut processes = BTreeMap::new();
        if self.is_empty() {
            return Ok(processes);
        }
        if let Some(name) = manifest
            .processes
            .keys()
            .find(|name| name.starts_with(PREFIX))
        {
            bail!("service {name} cannot be shared: names starting with {PREFIX} are Parcela's");
        }
        for endpoint in endpoints {
            if self.lan.is_some() {
                let program = self.lan_publisher(state, endpoint)?;
                processes.insert(format!("{PREFIX}lan-{}", endpoint.service), program);
            }
            if let Some(tailnet) = &self.tailscale {
                let name = format!("{PREFIX}tailscale-{}", endpoint.service);
                let Some(ingress) = tailnet.ingress else {
                    // Keep legacy process names so down can reap them, but
                    // never reconstruct a direct, unleased publisher.
                    processes.insert(name, Program::Shell("false".into()));
                    continue;
                };
                let path = crate::state::sockets::serve(state, ingress, &endpoint.service)?;
                let target = format!(
                    "unix:{}",
                    path.to_str().context("non-UTF-8 Tailscale socket path")?
                );
                let port = tailnet.ports[&endpoint.service];
                processes.insert(
                    name,
                    Program::Serve {
                        daemon: Box::new(tailnet.clone()),
                        port,
                        target,
                    },
                );
            }
        }
        Ok(processes)
    }
}

impl Tailnet {
    /// Every publisher launch, including a retry after a daemon restart,
    /// rechecks the node before sending Serve any private socket path.
    pub(crate) fn publisher(&self, port: u16, target: &str) -> Result<Command> {
        self.check_daemon(self.socket.as_deref())?;
        let mut command = Command::new(&self.binary);
        if let Some(socket) = &self.socket {
            command.arg(format!("--socket={socket}"));
        }
        command
            .arg("serve")
            .arg(format!("--https={port}"))
            .arg(target);
        Ok(command)
    }

    pub fn check_daemon(&self, socket: Option<&str>) -> Result<()> {
        ensure!(
            socket == self.socket.as_deref(),
            "Tailscale socket changed since startup. Run `parcela restart` with the intended sharing options"
        );
        let node = self.node_id.as_deref().context(
            "missing recorded Tailscale node ID. Stop the legacy run with `parcela down`",
        )?;
        let (_, host, _) = Self::inspect(Path::new(&self.binary), socket, Some(node))?;
        ensure!(
            self.host == host,
            "Tailscale DNS name changed. Restart with explicit sharing flags"
        );
        Ok(())
    }

    fn inspect(
        binary: &Path,
        socket: Option<&str>,
        expected: Option<&str>,
    ) -> Result<(Value, String, Option<String>)> {
        if let Some(path) = socket {
            check_socket(path)?;
        }
        let status = tailscale_json(binary, socket, &["status", "--json"])?;
        ensure!(
            status["BackendState"] == "Running",
            "the selected Tailscale daemon is not connected"
        );
        let host = status["Self"]["DNSName"]
            .as_str()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_owned();
        ensure!(
            !host.is_empty(),
            "tailscale reports no name for this machine; turn on MagicDNS"
        );
        ensure!(
            has_capability(&status["Self"], "https"),
            "tailscale HTTPS certificates are off; turn on HTTPS at https://login.tailscale.com/admin/dns"
        );
        let node_id = status["Self"]["ID"].as_str().filter(|id| !id.is_empty());
        ensure!(
            node_id.is_some(),
            "missing Tailscale node ID on the selected daemon"
        );
        ensure!(
            expected.is_none() || expected == node_id,
            "Tailscale node changed. Run `parcela restart` with the intended sharing options"
        );
        let node_id = node_id.map(str::to_owned);
        Ok((status, host, node_id))
    }

    fn plan(binary: &Path, request: &Request, endpoints: &[Endpoint]) -> Result<Self> {
        let socket = request.tailscale_socket.as_deref();
        let (status, host, node_id) =
            Self::inspect(binary, socket, request.tailscale_node_id.as_deref())?;
        let mut used = BTreeSet::new();
        used_ports(
            &tailscale_json(binary, socket, &["serve", "status", "--json"])?,
            &mut used,
        );
        // A process outside `tailscale serve`, such as a host-network proxy, can listen on the
        // tailnet address itself. Serve would then retry its bind forever and answer TLS errors.
        // A private userspace daemon has no host network interface. Probing
        // its IP through the host could reach an unrelated tailnet instead.
        let addresses: Vec<IpAddr> = status["Self"]["TailscaleIPs"]
            .as_array()
            .filter(|_| socket.is_none())
            .into_iter()
            .flatten()
            .filter_map(|ip| ip.as_str()?.parse().ok())
            .collect();
        let mut free = TAILNET_PORTS
            .into_iter()
            .chain(TAILNET_PORTS[TAILNET_PORTS.len() - 1] + 1..=u16::MAX)
            .filter(|port| !used.contains(port) && !listened(&addresses, *port));
        let ports = endpoints
            .iter()
            .map(|endpoint| {
                let port = free.next().context("no free tailnet HTTPS port")?;
                Ok((endpoint.service.clone(), port))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            binary: binary.to_str().context("non-UTF-8 tailscale path")?.into(),
            socket: request.tailscale_socket.clone(),
            node_id,
            ingress: Some(uuid::Uuid::new_v4()),
            host,
            ports,
        })
    }
}

/// `notes.localhost` on this machine is `notes.local` on the LAN.
pub fn local_host(hostname: &str) -> String {
    format!("{}.local", hostname.trim_end_matches(".localhost"))
}

/// The address of the interface the default route uses. Connecting a UDP socket sends nothing.
pub(crate) fn lan_address() -> Result<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    let address = socket
        .connect((Ipv4Addr::new(192, 0, 2, 1), 9))
        .and_then(|()| socket.local_addr())
        .ok()
        .and_then(|address| match address.ip() {
            std::net::IpAddr::V4(ip) => Some(ip),
            std::net::IpAddr::V6(_) => None,
        })
        .filter(|ip| !ip.is_unspecified() && !ip.is_loopback())
        .context("no LAN address; connect to a network first")?;
    // Tailscale's 100.64.0.0/10: the default route goes through an exit node, not the LAN.
    ensure!(
        !(address.octets()[0] == 100 && address.octets()[1] & 0xc0 == 64),
        "the default route goes through Tailscale ({address}), not a LAN; use --tailscale"
    );
    Ok(address)
}

/// A lowercase domain of at least two DNS labels. Each environment's name becomes one more label,
/// so a single wildcard certificate covers them all.
pub(crate) fn domain_name(value: &str) -> Result<String> {
    let name = value.trim_end_matches('.').to_ascii_lowercase();
    ensure!(
        name.contains('.'),
        "domain {value}: use a domain you control, such as dev.example.com"
    );
    for label in name.split('.') {
        crate::project::config::dns_label(label).with_context(|| format!("domain {value}"))?;
    }
    ensure!(
        !["localhost", "local"]
            .iter()
            .any(|suffix| name.ends_with(&format!(".{suffix}"))),
        "domain {value}: .localhost and .local names are Parcela's own"
    );
    Ok(name)
}

/// Refuse a loopback port someone else holds. The proxy's own domain listener is fine.
fn probe_domain(state: &Path, port: u16) -> Result<()> {
    if TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
        || crate::proxy::router::listening(state, "domain", &format!("127.0.0.1:{port}"))
    {
        return Ok(());
    }
    bail!(
        "port {port} on 127.0.0.1 is already in use by {}; pick another with --domain-port",
        crate::process::port_holder(port)
    )
}

/// RFC 1918 and link-local addresses. A public address would serve the app to the internet.
pub(crate) fn private_network(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local()
}

/// Refuse a LAN port someone else holds. The proxy's own LAN listener is fine.
fn probe_lan(state: &Path, ip: Ipv4Addr, port: u16) -> Result<()> {
    if TcpListener::bind((ip, port)).is_ok()
        || crate::proxy::router::listening(state, "lan", &format!("{ip}:{port}"))
    {
        return Ok(());
    }
    bail!(
        "port {port} on {ip} is already in use by {}",
        crate::process::port_holder(port)
    )
}

/// Whether an interface still has `ip`. Caddy cannot listen on an address that left.
pub fn present(ip: Ipv4Addr) -> bool {
    interfaces().iter().any(|(_, address)| *address == ip)
}

/// Every IPv4 address with the name of the interface that holds it.
pub fn interfaces() -> Vec<(String, Ipv4Addr)> {
    interface_addresses()
        .into_iter()
        .map(|(name, address, _)| (name, address))
        .collect()
}

fn interface_addresses() -> Vec<(String, Ipv4Addr, u32)> {
    let mut list = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `list`, which is walked read-only and freed once below.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut entry = list;
    while !entry.is_null() {
        // SAFETY: `entry` is a node of the list getifaddrs returned.
        let interface = unsafe { &*entry };
        if !interface.ifa_addr.is_null()
            && i32::from(unsafe { (*interface.ifa_addr).sa_family }) == libc::AF_INET
        {
            // SAFETY: an AF_INET address is a sockaddr_in, and ifa_name a C string.
            let (address, name) = unsafe {
                (
                    &*(interface.ifa_addr as *const libc::sockaddr_in),
                    std::ffi::CStr::from_ptr(interface.ifa_name),
                )
            };
            found.push((
                name.to_string_lossy().into_owned(),
                Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr)),
                interface.ifa_flags,
            ));
        }
        entry = interface.ifa_next;
    }
    // SAFETY: `list` came from getifaddrs and is freed once.
    unsafe { libc::freeifaddrs(list) };
    found
}

/// Offline validation for `config` and `sharing` when the daemon may be stopped.
pub(crate) fn validate_socket_path(socket: &str) -> Result<()> {
    let path = Path::new(socket);
    ensure!(
        path.is_absolute()
            && path.file_name().is_some()
            && !socket.chars().any(char::is_control)
            && !path
                .components()
                .any(|component| component == std::path::Component::ParentDir),
        "sharing.tailscale_socket requires an absolute Unix socket path"
    );
    Ok(())
}

fn check_socket(socket: &str) -> Result<()> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    validate_socket_path(socket)?;
    let path = Path::new(socket);
    crate::state::private::existing_directory(path.parent().context("missing socket parent")?)
        .context("sharing.tailscale_socket needs a private parent directory (700)")?;
    let info =
        std::fs::symlink_metadata(path).context("cannot inspect sharing.tailscale_socket")?;
    // SAFETY: getuid has no arguments and cannot fail.
    ensure!(
        info.file_type().is_socket() && info.uid() == unsafe { libc::getuid() },
        "sharing.tailscale_socket must be a Unix socket owned by this account"
    );
    Ok(())
}

fn tailscale_json(binary: &Path, socket: Option<&str>, args: &[&str]) -> Result<Value> {
    let mut command = Command::new(binary);
    if let Some(path) = socket {
        command.arg(format!("--socket={path}"));
    }
    command.args(args);
    let output = crate::process::capture(&mut command, Duration::from_secs(10), 4 << 20)?;
    ensure!(
        output.status.success(),
        "tailscale {} failed on the selected daemon ({})",
        args.join(" "),
        output.status
    );
    serde_json::from_slice(&output.stdout)
        .with_context(|| format!("unreadable output from tailscale {}", args.join(" ")))
}

fn has_capability(node: &Value, name: &str) -> bool {
    let listed = node["Capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    let mapped = node["CapMap"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys().map(String::as_str));
    listed.chain(mapped).any(|capability| {
        let capability = capability.to_ascii_lowercase();
        capability == name || capability.ends_with(&format!("/{name}"))
    })
}

/// Whether another process listens on `port` at one of `addresses`. It connects rather than binds:
/// without root, binding 443 fails with permission denied before the kernel checks who holds it.
fn listened(addresses: &[IpAddr], port: u16) -> bool {
    addresses.iter().any(|ip| {
        TcpStream::connect_timeout(&SocketAddr::new(*ip, port), Duration::from_millis(300)).is_ok()
    })
}

/// Every port in a `tailscale serve status --json`, background and foreground.
fn used_ports(value: &Value, used: &mut BTreeSet<u16>) {
    let Some(object) = value.as_object() else {
        return;
    };
    for (key, value) in object {
        let ports: Vec<&str> = match key.as_str() {
            "TCP" => value
                .as_object()
                .into_iter()
                .flat_map(|map| map.keys().map(String::as_str))
                .collect(),
            "Web" => value
                .as_object()
                .into_iter()
                .flat_map(|map| map.keys().filter_map(|host| host.rsplit(':').next()))
                .collect(),
            _ => Vec::new(),
        };
        used.extend(
            ports
                .into_iter()
                .filter_map(|port| port.parse::<u16>().ok()),
        );
        used_ports(value, used);
    }
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn endpoint(service: &str, hostname: &str, port: u16) -> Endpoint {
        Endpoint {
            service: service.into(),
            hostname: hostname.into(),
            backend_port: port,
            public_url: format!("https://{hostname}:1443"),
        }
    }

    fn shared() -> Share {
        Share {
            lan: Some(Ipv4Addr::new(192, 168, 1, 20)),
            lan_port: Some(1443),
            lan_interface: Some("fixture".into()),
            lan_run: Some(uuid::Uuid::new_v4()),
            tailscale: Some(Tailnet {
                binary: "/usr/local/bin/tailscale".into(),
                socket: None,
                node_id: None,
                ingress: Some(uuid::Uuid::new_v4()),
                host: "mb.tail1.ts.net".into(),
                ports: BTreeMap::from([("web".into(), 443), ("api".into(), 8443)]),
            }),
            domains: vec![
                Domain {
                    binding_path: None,
                    service: None,
                    prefix: None,
                    paired: false,
                    name: "dev.example.com".into(),
                    port: DOMAIN_PORT,
                },
                Domain {
                    binding_path: None,
                    service: None,
                    prefix: None,
                    paired: false,
                    name: "tower.example.org".into(),
                    port: DOMAIN_PORT,
                },
            ],
            ..Share::default()
        }
    }

    #[test]
    fn zone_keeps_service_names_in_one_dns_label() {
        let plan = shared();
        let domain = &plan.domains[0];
        assert_eq!(
            domain.host("api-pr42-shop.localhost"),
            "api-pr42-shop.dev.example.com"
        );
        let validate = |n| domain.checked_host(&format!("{}.localhost", "a".repeat(n)));
        assert!(validate(63).is_ok());
        assert!(validate(64).is_err());
    }

    #[test]
    fn lan_refuses_public_addresses() {
        for ip in ["192.168.1.20", "10.0.0.5", "172.16.4.1", "169.254.10.2"] {
            assert!(private_network(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["203.0.113.7", "8.8.8.8", "172.32.0.1", "100.100.1.1"] {
            assert!(!private_network(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn tailnet_ports_skip_addresses_another_process_holds() {
        let loopback = [IpAddr::V4(Ipv4Addr::LOCALHOST)];
        let holder = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = holder.local_addr().unwrap().port();
        assert!(listened(&loopback, port));
        drop(holder);
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while listened(&loopback, port) {
            assert!(
                std::time::Instant::now() < deadline,
                "closed test listener still accepts connections"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn urls_and_hosts_cover_lan_tailnet_and_domain() {
        let web = endpoint("web", "notes.localhost", 24001);
        let api = endpoint("api", "api-notes.localhost", 24002);
        let share = shared();
        assert_eq!(
            share
                .routes(&web)
                .into_iter()
                .map(|(_, kind)| kind)
                .collect::<Vec<_>>(),
            [
                RouteKind::Lan,
                RouteKind::Tailscale,
                RouteKind::Domain,
                RouteKind::Domain
            ]
        );
        assert_eq!(
            share.urls(&web),
            [
                "https://notes.local:1443",
                "https://mb.tail1.ts.net",
                "https://notes.dev.example.com",
                "https://notes.tower.example.org"
            ]
        );
        assert_eq!(
            share.urls(&api),
            [
                "https://api-notes.local:1443",
                "https://mb.tail1.ts.net:8443",
                "https://api-notes.dev.example.com",
                "https://api-notes.tower.example.org"
            ]
        );
        assert_eq!(
            share.hosts(&[web, api]),
            "notes.local,api-notes.local,mb.tail1.ts.net,notes.dev.example.com,api-notes.dev.example.com,notes.tower.example.org,api-notes.tower.example.org"
        );
        assert_eq!(Share::default().hosts(&[]), "");
    }

    #[test]
    fn interfaces_name_the_holder_of_each_address() {
        let loopback = interfaces()
            .into_iter()
            .find(|(_, address)| *address == Ipv4Addr::LOCALHOST)
            .expect("an interface holds 127.0.0.1");
        assert!(loopback.0.starts_with("lo"), "{loopback:?}");
        assert!(present(Ipv4Addr::LOCALHOST));
        assert!(!present(Ipv4Addr::new(192, 0, 2, 1)));
    }

    #[test]
    fn lan_urls_and_mdns_drop_the_port_through_the_lan_redirect() {
        let share = Share {
            lan_port: Some(443),
            tailscale: None,
            domains: Vec::new(),
            ..shared()
        };
        let web = endpoint("web", "notes.localhost", 24001);
        assert_eq!(share.urls(&web), ["https://notes.local"]);
        let manifest = Manifest::parse(
            "version: 1\nproject: notes\nservices:\n  web:\n    command: serve\n    http: {healthcheck: /}\n",
        )
        .unwrap();
        let programs = share
            .processes(Path::new("/"), &manifest, &[web], 1443)
            .unwrap();
        let Program::Shell(task) = &programs["parcela-lan-web"] else {
            panic!()
        };
        assert!(task.contains("__lan-publisher") && task.contains("notes.local"));
    }

    #[test]
    fn system_daemon_cannot_switch_accounts_during_a_run() {
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join("system");
        crate::state::private::directory(&private).unwrap();
        let fake = private.join("tailscale");
        crate::state::private::write_executable(&fake, br#"#!/bin/sh
case "$*" in
  'status --json') echo '{"BackendState":"Running","Self":{"ID":"first","DNSName":"machine.tail.ts.net.","Capabilities":["https"]}}' ;;
  'serve status --json') echo '{}' ;;
  *) exit 1 ;;
esac
"#).unwrap();
        let mut node = Tailnet::plan(
            &fake,
            &Request::default(),
            &[endpoint("web", "shop.localhost", 24001)],
        )
        .unwrap();
        assert_eq!(node.node_id.as_deref(), Some("first"));
        node.check_daemon(None).unwrap();
        node.host = "other.tail.ts.net".into();
        assert!(node.check_daemon(None).is_err());
        node.host = "machine.tail.ts.net".into();
        for id in [Some("second".into()), None] {
            node.node_id = id;
            assert!(node.publisher(443, "unix:/unused").is_err());
            let saved = Share {
                tailscale: Some(node.clone()),
                ..Default::default()
            };
            assert!(saved.restart_request(&Default::default()).is_err());
            assert!(saved.check_restore(&Default::default()).is_err());
        }
    }

    #[test]
    fn dedicated_daemon_is_used_for_status_ports_publish_and_recovery() {
        use std::{fs, os::unix::net::UnixListener};
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join("alice's node");
        crate::state::private::directory(&private).unwrap();
        let socket = private.join("tailscaled.sock");
        let _listener = UnixListener::bind(&socket).unwrap();
        let path = socket.to_str().unwrap();
        let fake = private.join("fake");
        let id = private.join("id");
        let log = private.join("calls");
        fs::write(&id, "alice\n").unwrap();
        crate::state::private::write_executable(
            &fake,
            br#"#!/bin/sh
set -eu
dir=${0%/*}
echo "$1" >> "$dir/calls"
[ "$1" = "--socket=$dir/tailscaled.sock" ] || exit 31
shift
case "$*" in
  'status --json')
    read -r id < "$dir/id"
    printf '{"BackendState":"Running","Self":{"ID":"%s","DNSName":"alice.tail.ts.net.","Capabilities":["https"]}}' "$id" ;;
  'serve status --json') echo '{"TCP":{"443":{}}}' ;;
  'serve --https=8443 '*) exit 0 ;;
  *) exit 32 ;;
esac
"#,
        )
        .unwrap();

        let mut request = Request {
            tailscale: true,
            tailscale_socket: Some(path.into()),
            ..Default::default()
        };
        let web = endpoint("web", "notes.localhost", 24001);
        let endpoints = [web];
        let plan = Tailnet::plan(&fake, &request, &endpoints).unwrap();
        assert_eq!(plan.ports["web"], 8443);
        assert_eq!(plan.node_id.as_deref(), Some("alice"));
        let share = Share {
            tailscale: Some(plan),
            ..Default::default()
        };
        let saved: Share = serde_json::from_value(serde_json::to_value(&share).unwrap()).unwrap();
        let manifest = Manifest::parse(
            "version: 1\nproject: notes\nservices: {web: {command: serve, http: {healthcheck: /}}}\n",
        ).unwrap();
        let publisher = &saved
            .processes(&private, &manifest, &endpoints, 1443)
            .unwrap()["parcela-tailscale-web"];
        let Program::Serve {
            daemon,
            port,
            target,
        } = publisher
        else {
            panic!()
        };
        assert!(target.starts_with("unix:"));
        assert!(
            daemon
                .publisher(*port, target)
                .unwrap()
                .status()
                .unwrap()
                .success()
        );
        let mut policy = crate::state::host::Sharing::default();
        assert!(saved.check_restore(&policy).is_err());
        policy.tailscale_socket = Some(path.into());
        saved.check_restore(&policy).unwrap();
        assert_eq!(
            fs::read_to_string(&log).unwrap(),
            format!("--socket={path}\n").repeat(5)
        );

        fs::write(&id, "different-device\n").unwrap();
        assert!(daemon.publisher(*port, target).is_err());
        assert!(saved.check_restore(&policy).is_err());
        request.tailscale_node_id = Some("alice".into());
        assert!(Tailnet::plan(&fake, &request, &endpoints).is_err());
        fs::write(&id, "\n").unwrap();
        assert!(saved.check_restore(&policy).is_err());
        fs::remove_file(&id).unwrap();
        // An unavailable daemon must never cause a retry without --socket.
        let before = fs::read_to_string(&log).unwrap();
        assert!(Tailnet::plan(&fake, &request, &endpoints).is_err());
        let after = fs::read_to_string(&log).unwrap();
        assert_eq!(after, format!("{before}--socket={path}\n"));
        fs::remove_file(&socket).unwrap();
        assert!(Tailnet::plan(&fake, &request, &endpoints).is_err());
        assert_eq!(fs::read_to_string(&log).unwrap(), after);
    }

    #[test]
    fn dedicated_daemon_needs_a_private_unix_socket() {
        use std::{
            fs,
            os::unix::{
                fs::{PermissionsExt, symlink},
                net::UnixListener,
            },
        };
        for path in [
            "relative.sock",
            "~/tailscaled.sock",
            "/",
            "/tmp/../outside",
            "/tmp/path\n",
        ] {
            assert!(validate_socket_path(path).is_err(), "{path:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join("node");
        crate::state::private::directory(&private).unwrap();
        let path = private.join("daemon.sock");
        let linked = private.join("linked");
        let socket = path.to_str().unwrap();
        fs::write(&path, "").unwrap();
        assert!(check_socket(socket).is_err());
        fs::remove_file(&path).unwrap();
        let _listener = UnixListener::bind(&path).unwrap();
        symlink(&path, &linked).unwrap();
        assert!(check_socket(linked.to_str().unwrap()).is_err());
        fs::set_permissions(private, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(check_socket(socket).is_err());
    }

    #[test]
    fn runs_saved_with_one_domain_still_load() {
        let old: Share =
            serde_json::from_str(r#"{"domain":{"name":"dev.example.com","port":1480}}"#).unwrap();
        assert_eq!(old.domains.len(), 1);
        let share = shared();
        let saved = serde_json::to_value(&share).unwrap();
        assert_eq!(saved["domains"].as_array().unwrap().len(), 2);
        assert_eq!(serde_json::from_value::<Share>(saved).unwrap(), share);
        assert!(
            serde_json::to_value(Share::default())
                .unwrap()
                .get("domains")
                .is_none()
        );
    }

    #[test]
    fn old_serve_runs_can_be_stopped_but_never_republished_directly() {
        let share: Share = serde_json::from_value(json!({
            "tailscale": {"binary": "tailscale", "host": "node.ts.net", "ports": {"web": 443}}
        }))
        .unwrap();
        assert!(
            share
                .check_recovery()
                .unwrap_err()
                .to_string()
                .contains("parcela down")
        );
        let manifest = Manifest::parse(
            "version: 1\nproject: notes\nservices:\n  web:\n    command: serve\n    http: {healthcheck: /}\n",
        ).unwrap();
        let processes = share
            .processes(
                Path::new("/"),
                &manifest,
                &[endpoint("web", "notes.localhost", 24001)],
                1443,
            )
            .unwrap();
        assert_eq!(
            processes["parcela-tailscale-web"],
            Program::Shell("false".into())
        );
    }

    #[test]
    fn publishers_run_per_service() {
        let manifest = Manifest::parse(
            "version: 1\nproject: notes\nservices:\n  web:\n    command: serve\n    http: {healthcheck: /}\n",
        )
        .unwrap();
        let share = shared();
        let state = tempfile::tempdir().unwrap();
        let ingress = share.tailscale.as_ref().unwrap().ingress.unwrap();
        let socket = |id, service| crate::state::sockets::serve(state.path(), id, service).unwrap();
        let web = socket(ingress, "web");
        assert_ne!(web, socket(ingress, "api"));
        assert_ne!(web, socket(uuid::Uuid::new_v4(), "web"));
        assert!(web.as_os_str().len() < 104);
        let processes = share
            .processes(
                state.path(),
                &manifest,
                &[endpoint("web", "notes.localhost", 24001)],
                1443,
            )
            .unwrap();
        let Program::Shell(task) = &processes["parcela-lan-web"] else {
            panic!()
        };
        assert!(task.contains("192.168.1.20") && task.contains("fixture"));
        assert_eq!(
            processes["parcela-tailscale-web"],
            Program::Serve {
                daemon: Box::new(share.tailscale.unwrap()),
                port: 443,
                target: format!("unix:{}", web.display())
            }
        );
    }

    #[test]
    fn project_services_cannot_take_publisher_names() {
        let manifest = Manifest::parse(
            "version: 1\nproject: notes\nservices:\n  web:\n    command: serve\n    http: {healthcheck: /}\n  parcela-lan-web:\n    command: serve\n",
        )
        .unwrap();
        let error = shared()
            .processes(Path::new("/"), &manifest, &[], 1443)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("names starting with parcela- are Parcela's"),
            "{error}"
        );
        assert!(
            Share::default()
                .processes(Path::new("/"), &manifest, &[], 1443)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn serve_status_ports_include_foreground_sessions() {
        let mut used = BTreeSet::new();
        used_ports(
            &json!({"TCP": {"443": {"HTTPS": true}}, "Foreground": {"abc": {"TCP": {"8447": {}}, "Web": {"mb.ts.net:8448": {}}}}}),
            &mut used,
        );
        assert_eq!(used, BTreeSet::from([443, 8447, 8448]));
    }

    #[test]
    fn domains_are_lowercase_names_parcela_does_not_own() {
        assert_eq!(domain_name("Dev.Example.com.").unwrap(), "dev.example.com");
        for bad in [
            "example",
            "dev..example.com",
            "-dev.example.com",
            "dev.localhost",
            "mb.local",
            "dev_x.example.com",
        ] {
            assert!(domain_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn https_capability_is_found_in_either_list() {
        assert!(has_capability(&json!({"Capabilities": ["https"]}), "https"));
        assert!(has_capability(
            &json!({"CapMap": {"https://tailscale.com/cap/https": null}}),
            "https"
        ));
        assert!(!has_capability(&json!({"Capabilities": ["ssh"]}), "https"));
    }
}
