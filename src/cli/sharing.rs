//! The request for a new run, without registering, probing an interface or starting a publisher.
use super::{args::Sharing, commands::project, output::Output};
use anyhow::{Context, Result, anyhow, ensure};
use clap::{ArgMatches, parser::ValueSource};
use parcela::{
    environment::launch::{Launch, validate_request},
    project::startup,
    proxy::frontdoor::FrontDoor,
    share::Request,
    state::{
        host::Host,
        registry::{Registry, Role},
    },
};
use serde_json::json;
use std::{collections::BTreeMap, path::Path};

impl Sharing {
    pub(super) fn request(self) -> Result<Request> {
        if self.no_share {
            return Ok(Request::default());
        }
        // Parse only when used. A malformed environment default must neither defeat
        // --no-share nor be quoted in an error (it may contain a credential).
        let domain_port =
            self.domain_port
                .map(|text| {
                    text.parse::<u16>().ok().filter(|p| *p >= 1024).context(
                        "--domain-port or PARCELA_DOMAIN_PORT must be between 1024 and 65535",
                    )
                })
                .transpose()?;
        Ok(Request {
            lan: self.lan,
            lan_ip: self.lan_ip,
            tailscale: self.tailscale,
            tailscale_socket: None,
            tailscale_node_id: None,
            domains: self.domains,
            domain_port,
            service: None,
            pinned_service: None,
            pair_domains: false,
            ..Request::default()
        })
    }
}

pub(super) fn preview(
    state: &Path,
    path: &Path,
    naming: startup::Request,
    sharing: Sharing,
    matches: &ArgMatches,
    out: Output,
) -> Result<i32> {
    let (source_path, manifest) = project(path).map_err(|_| {
        anyhow!("cannot read a valid parcela.yaml here. Run `parcela doctor` in the project")
    })?;
    let no_share = sharing.no_share;
    let mut request = sharing.request()?;
    let http = !manifest.services.is_empty();
    let host = if no_share {
        Host::default()
    } else {
        // Suppress parser context that may contain part of the user's YAML.
        Host::current()
            .map_err(|_| anyhow!("cannot read valid host settings. Check `parcela config`"))?
    };
    let registry = Registry::open(state, false)?;
    let identity = naming.resolve(registry.as_ref(), &manifest, &source_path)?;
    let defaults = !no_share && host.share(&mut request, &manifest, identity.role);
    validate_request(
        &manifest,
        Launch::Up,
        None,
        manifest.readiness_timeout_seconds,
        &request,
    )?;
    request.validate()?;
    request.domain_names().map_err(|_| anyhow!("invalid sharing domain. Use a DNS name such as dev.example.com, without a URL, port or credentials"))?;
    let routes = request.domain_routes()?;
    let domains: Vec<_> = routes.iter().map(|d| d.name.as_str()).collect();
    let domain_port = routes.first().map(|d| d.port);
    let service = routes.first().and_then(|d| d.service.as_ref());
    let mut domain_urls = BTreeMap::new();
    if let Some(port) = domain_port {
        let base = manifest.hostname(identity.role == Role::Primary, &identity.label)?;
        for (service, local) in manifest.service_hosts(&base)? {
            let mut urls = Vec::new();
            for route in &routes {
                urls.push(format!("https://{}", route.checked_host(&local)?));
            }
            domain_urls.insert(service, urls);
        }
        let proxy = FrontDoor::load(state)
            .map_err(|_| anyhow!("cannot read the HTTPS port. Check `parcela doctor`"))?;
        ensure!(
            port != proxy.https,
            "--domain-port {port} is the proxy's HTTPS port. Pick another"
        );
    }
    let lan_enabled = request.lan || request.lan_ip.is_some();
    let source = |key: &str, flag: &str, env: &str, configured: bool| {
        if no_share {
            return "--no-share".to_owned();
        }
        // A positive flag or environment request selects the publisher set.
        // A false boolean alone leaves host defaults eligible.
        let requested = !matches!(key, "lan" | "tailscale") || matches.get_flag(key);
        match matches.value_source(key) {
            Some(ValueSource::CommandLine) => flag,
            _ if key == "lan" && !requested && matches.contains_id("lan_ip") => "--lan-ip",
            Some(ValueSource::EnvVariable) if requested || !configured => env,
            _ if configured && http => return format!("sharing.{key}"),
            _ => "default",
        }
        .to_owned()
    };
    let lan_source = source(
        "lan",
        "--lan",
        "PARCELA_LAN",
        defaults && host.sharing.lan.is_some(),
    );
    let tailscale_source = source(
        "tailscale",
        "--tailscale",
        "PARCELA_TAILSCALE",
        defaults && host.sharing.tailscale.is_some(),
    );
    let domains_source = source(
        "domains",
        "--domain",
        "PARCELA_DOMAIN",
        !request.domains.is_empty(),
    );
    let port_source = if service.is_some() {
        "sharing.service".into()
    } else {
        source(
            "domain_port",
            "--domain-port",
            "PARCELA_DOMAIN_PORT",
            host.sharing.domain_port.is_some(),
        )
    };
    let ip_source = if matches.contains_id("lan_ip") {
        "--lan-ip"
    } else if request.lan_ip.is_some() {
        "sharing.lan_ip"
    } else {
        "detected at startup"
    };
    let report = json!({
        "role": identity.role,
        "http": http,
        "no_share": no_share,
        "domains": domains,
        "domain_urls": domain_urls,
        "domain_port": domain_port, "service":service.map(|b| &b.service),
        "pair_domains": request.pair_domains,
        "lan": lan_enabled,
        "lan_ip": request.lan_ip,
        "lan_alias":request.lan_alias, "lan_relay":request.lan_relay,
        "tailscale": request.tailscale,
        "tailscale_socket": request.tailscale_socket,
        "sources": {
            "domains": domains_source,
            "domain_port": domain_port.map(|_| &port_source),
            "lan": lan_source,
            "lan_ip": lan_enabled.then_some(ip_source),
            "tailscale": tailscale_source,
        },
    });
    out.emit(&report, |style| {
        let heading = if !http {
            "No HTTP services to share"
        } else if request.any() {
            "Sharing for a new run"
        } else {
            "Local only for a new run"
        };
        let domain = match domain_port {
            Some(port) => format!("{} ({domains_source}) via 127.0.0.1:{port} ({port_source})", domains.join(", ")),
            None => format!("off ({domains_source})"),
        };
        let domain = if domain_port.is_some() {
            let access = if request.pair_domains { "Approve each browser with parcela devices" } else if service.is_some() { "Anyone allowed by the Service grant can reach the app" } else { "Anyone allowed by the front proxy can reach the app" };
            let mut result = format!("{domain}\n  Access     {access}");
            for (service,urls) in &domain_urls {
                result.push_str(&format!("\n  {service:<10} {}",urls.join(", ")));
            }
            result
        } else { domain };
        let lan = if lan_enabled {
            match request.lan_ip {
                Some(ip) => format!("on ({lan_source}) at {ip} ({ip_source})"),
                None => format!("on ({lan_source}), address detected at startup"),
            }
        } else { format!("off ({lan_source})") };
        let domain=if request.tailscale && request.pair_domains{format!("{domain}\n  Serve bypasses domain browser approval.")}else{domain};
        let tail = match &request.tailscale_socket {
            Some(path) => format!("on via {path}"),
            None if request.tailscale => "on via system daemon".into(),
            None => "off".into(),
        };
        format!("{} ({})\n  Domains    {domain}\n  LAN        {lan}\n  Tailnet    {tail} ({tailscale_source})\n\n--no-share disables all three for one run. Existing runs are unchanged.\n",style.bold(heading), identity.role.as_str())
    })?;
    Ok(0)
}
