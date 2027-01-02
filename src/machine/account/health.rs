//! Read-only account and service diagnostics. No agent startup, registration,
//! signing request, application request or listener discovery from a project.
use super::{Account, Agent, Command, Machine, ipc, link, policy, request};
use crate::{
    ingress::issuer::{Anchor, Status},
    machine::{edge::protocol::Health, trust},
};
use anyhow::{Result, ensure};
use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::Path,
    sync::Arc,
    time::Duration,
};
use time::OffsetDateTime;
use tokio::{net::TcpStream, task::spawn_blocking, time::timeout};
use tokio_rustls::TlsConnector;
use uuid::Uuid;

const BUDGET: Duration = Duration::from_millis(1500);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentReply {
    challenge: Uuid,
    protocol: u32,
    version: String,
    last_renewal_ms: Option<u64>,
}

impl Agent {
    pub(super) fn check(&self, challenge: Uuid) -> Result<Value> {
        Ok(serde_json::to_value(AgentReply {
            challenge,
            protocol: ipc::VERSION,
            version: ipc::RELEASE.to_owned(),
            last_renewal_ms: self.routes.read().expect("routes").last_ack,
        })?)
    }

    pub(super) async fn dashboard_health(self: &Arc<Self>) -> Result<Value> {
        // A browser fixture has a real loopback lease but no installed
        // policy, service sockets or host trust to inspect.
        #[cfg(test)]
        if self.account.fixture_state.is_some() {
            let ack = self.routes.read().expect("routes").last_ack;
            return Ok(json!({
                "version": ipc::RELEASE, "agent_pid": std::process::id(), "port": self.port,
                "edge": if ack.is_some_and(ipc::fresh) {"connected"} else {"unavailable"},
            }));
        }
        // A compatible install can change limits while keeping the agent,
        // sessions and applications alive. Read the current enrollment.
        let agent = self.clone();
        let ((machine, proof), trust) =
            spawn_blocking(move || Ok::<_, anyhow::Error>((agent.enrolled()?, Trust::read())))
                .await??;
        let account = machine.account(self.account.uid)?;
        // Only one diagnostic worker can be waiting for a locked or slow
        // home. A late result must not become the next request's settings.
        let owner = async {
            let guard = self.settings_read.clone().lock_owned().await;
            let account = account.clone();
            spawn_blocking(move || {
                let _guard = guard;
                OwnerReport::inspect(&account)
            })
            .await
        };
        let (edge, report) =
            tokio::join!(probe_edge(&machine, account, proof), timeout(BUDGET, owner));
        let ack = self.routes.read().expect("routes").last_ack;
        let mut health = json!({
            "version": ipc::RELEASE, "agent_pid": std::process::id(),
            "port": self.port, "lan_port": self.lan_port, "trust_fingerprint": trust.sha256,
            "expires_at": trust.expires_at, "trusted": trust.system_trusted,
            "edge": if ack.is_some_and(ipc::fresh) {"connected"} else {"unavailable"},
            "last_renewal_ms": ack, "observed_ms": ipc::stamp()?,
        });
        details(
            &mut health,
            &machine,
            account,
            edge.as_ref(),
            report
                .ok()
                .and_then(Result::ok)
                .unwrap_or_else(OwnerReport::unavailable),
        );
        Ok(health)
    }
}

async fn probe_agent(account: &Account) -> Result<AgentReply> {
    let mut cli = ipc::connect(&account.runtime().join("cli.sock"), account.uid).await?;
    let challenge = Uuid::new_v4();
    let reply: AgentReply =
        serde_json::from_value(request(&mut cli, account, Command::Check(challenge)).await?)?;
    ensure!(
        reply.challenge == challenge
            && reply.protocol == ipc::VERSION
            && reply.version == ipc::RELEASE,
        "incompatible_agent"
    );
    Ok(reply)
}

async fn probe_edge(machine: &Machine, account: &Account, proof: String) -> Option<Health> {
    timeout(BUDGET, link::check(machine, account, proof))
        .await
        .ok()?
        .ok()
}

// An address lookup must not probe the local trust store or walk the
// user's checkouts, home directory or process registry.
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub(in crate::machine) async fn private_dashboard(
    machine: &Machine,
    account: &Account,
) -> Result<Option<Value>> {
    let Some(t) = machine
        .tailnet
        .as_ref()
        .filter(|t| t.dashboard.contains(&account.id))
    else {
        return Ok(None);
    };
    let edge = probe_edge(machine, account, account.proof()?).await;
    Ok(Some(private_status(
        edge.as_ref().and_then(|h| h.remote.as_ref()),
        &t.device.fqdn,
    )))
}

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
fn private_status(remote: Option<&crate::machine::edge::protocol::Remote>, fqdn: &str) -> Value {
    let certificate = remote.and_then(|r| r.certificate);
    let reason = match remote {
        None => Some("edge_unavailable"),
        Some(r) if !r.online => Some("private_device_unavailable"),
        Some(_)
            if !matches!(
                certificate,
                Some(Status::Ready { .. } | Status::RenewalPending { .. })
            ) =>
        {
            Some("certificate_unavailable")
        }
        Some(r) if !r.agent => Some("private_agent_unavailable"),
        Some(_) => None,
    };
    json!({
        "ready":reason.is_none(),
        "reason":reason,
        "certificate":certificate,
        "url":reason.is_none().then(||format!("https://{}/",fqdn)),
    })
}

#[derive(Serialize)]
struct Trust {
    certificate: &'static str,
    sha256: Option<String>,
    expires_at: Option<i64>,
    valid: bool,
    system_trusted: Option<bool>,
}

impl Trust {
    fn read() -> Self {
        let anchor = Anchor::read(Path::new(policy::ANCHOR), 0).ok();
        Self::inspect(anchor.as_ref())
    }

    fn inspect(anchor: Option<&Anchor>) -> Self {
        let sha256 = anchor.map(Anchor::fingerprint);
        Self {
            certificate: policy::ANCHOR,
            system_trusted: sha256.as_ref().and_then(|s| trust::trusted(s).ok()),
            sha256,
            expires_at: anchor.map(Anchor::expires_at),
            valid: anchor.is_some_and(|ca| ca.valid_at(OffsetDateTime::now_utc().unix_timestamp())),
        }
    }
}

fn issuer_state(edge: Option<&Health>, now: i64) -> &'static str {
    match edge {
        None => "unknown",
        Some(Health { issuer: None, .. }) => "unavailable",
        Some(Health {
            issuer: Some(issuer),
            ..
        }) => {
            if !(issuer.valid_from..issuer.expires_at).contains(&now) {
                "certificate_invalid"
            } else {
                "reachable"
            }
        }
    }
}

// This allowlist is shared by the dashboard and the CLI. Never serialize the
// raw edge reply, the account's policy or an error from a peer.
// Only probe the home during an explicit diagnostic, as the login itself.
// A private catalog can remain accessible while an encrypted home is locked.
fn home_warning(account: &Account) -> Option<&'static str> {
    (account.headless
        && !account
            .home()
            .is_ok_and(|home| std::fs::read_dir(home.join(".")).is_ok()))
    .then_some(
        "The home directory is unavailable. Unlock it or restore access before starting projects.",
    )
}

struct OwnerReport {
    home: Option<&'static str>,
    settings: Value,
}

impl OwnerReport {
    fn inspect(account: &Account) -> Self {
        let home = home_warning(account);
        let settings = match super::Settings::load(account) {
            Ok(settings) => {
                let mut info = settings.report(account.max_runs);
                if settings.max_runs.is_some() {
                    info["reserved_runs"] = json!(super::Catalog::reserved(account).ok());
                }
                info
            }
            Err(error) => json!({
                "status":"invalid", "path":super::settings::FILE, "error":error.to_string()
            }),
        };
        Self { home, settings }
    }

    fn unavailable() -> Self {
        Self {
            home: None,
            settings: json!({
                "status":"unavailable", "path":super::settings::FILE,
                "error":"Account settings are unavailable. Check access to your home directory."
            }),
        }
    }

    fn report(self, out: &mut Value) {
        let settings = self.settings;
        if out["ready"] == true {
            if settings["status"] == "invalid" {
                out["ready"] = json!(false);
                out["reason"] = json!("account_config_invalid");
                out["next"] =
                    json!("Check ~/.config/parcela/config.yaml and run parcela doctor again.");
            } else if let Some(limit) = settings["personal_limit"].as_u64() {
                match settings["reserved_runs"].as_u64() {
                    Some(count) if count >= limit => {
                        out["next"] = json!(
                            "Run parcela status to check pending, active and closing runs before starting another."
                        );
                    }
                    None => {
                        out["ready"] = json!(false);
                        out["reason"] = json!("reservations_unavailable");
                        out["next"] =
                            json!("Check the workspace registry and run parcela doctor again.");
                    }
                    _ => {}
                }
            }
        }
        out["account_settings"] = settings;
    }
}

fn details(
    out: &mut Value,
    machine: &Machine,
    account: &Account,
    edge: Option<&Health>,
    owner: OwnerReport,
) {
    let issuer = edge.and_then(|h| h.issuer.as_ref());
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let mut warnings = Vec::new();
    warnings.extend(owner.home);
    out["headless"] = json!(account.headless);
    // Show only the public control origin to the enrolled owner. A link
    // conveys no authority and says nothing about peer or provider health.
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    if let Some(review) = machine.review().filter(|site| site.account == account.id) {
        out["review_inbox"] = json!({"host":review.control, "read_only":true});
    }
    if issuer.is_some_and(|s| (now..=now + 14 * 86_400).contains(&s.expires_at)) {
        warnings.push("Issuer certificate expires within 14 days. Ask the administrator to rotate the intermediate.");
    }
    if matches!(
        edge.and_then(|h| h.certificate),
        Some(Status::RenewalPending { .. })
    ) {
        warnings.push(
            "The dashboard certificate is still valid, but renewal is pending. Check the issuer.",
        );
    }
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    if let Some(t) = machine
        .tailnet
        .as_ref()
        .filter(|t| t.dashboard.contains(&account.id))
    {
        let remote = edge.and_then(|h| h.remote.as_ref());
        let certificate = remote.and_then(|r| r.certificate);
        let report = private_status(remote, &t.device.fqdn);
        out["capabilities"]["remote_dashboard"] = report["ready"].clone();
        out["remote_dashboard"] = report;
        if matches!(certificate, Some(Status::RenewalPending { .. })) {
            warnings.push(
                "The private dashboard certificate remains valid, but its renewal is pending.",
            );
        }
    }
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    if let Some(edge) = edge.filter(|h| !h.withdrawals.is_empty()) {
        warnings.push("Private app withdrawal is unconfirmed. Admission has closed. The affected names remain blocked until the device confirms cleanup.");
        out["private_withdrawals"] = json!(edge.withdrawals);
    }
    if let Some(error) = owner.settings["error"].as_str() {
        warnings.push(error);
    }
    if owner.settings["personal_limit"].is_number() && !owner.settings["reserved_runs"].is_number()
    {
        warnings.push("The number of reserved runs is unavailable. Check the workspace registry.");
    }
    out["warnings"] = json!(warnings);
    owner.report(out);
    out["revision"] = json!(machine.revision);
    out["backend"] = json!(machine.backend);
    out["max_runs"] = json!(account.max_runs);
    out["max_names"] = json!(account.max_names);
    out["streams"] = json!(account.streams);
    out["control_streams"] = json!(crate::ingress::DASHBOARD_STREAMS);
    out["lan"] = json!(machine.lan.as_ref().filter(|_| account.allow_lan));
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    if let Some(t) = machine
        .tailnet
        .as_ref()
        .filter(|t| t.apps.contains(&account.id))
    {
        out["tailnet_apps"] = json!(t.names);
        out["tailnet_device"] = json!(t.device.fqdn);
        out["tailnet_zone"] = json!(t.zones.get(&account.id).map(|zone| &zone.suffix));
        if t.names == crate::machine::policy::Naming::Services {
            out["service_host"] = json!(t.device.node);
            out["service_approvals"] = json!(
                t.services
                    .iter()
                    .filter(|(_, s)| s.owner == account.id)
                    .map(|(host, _)| format!("https://{host}"))
                    .collect::<Vec<_>>()
            );
        }
    }
    out["capabilities"]["sharing"] = json!(!out["lan"].is_null() || !out["tailnet_apps"].is_null());
    out["usage"] = json!(edge.and_then(|h| h.usage.as_ref()));
    out["protocol"] = json!(ipc::VERSION);
    out["edge_protocol"] = json!(edge.map(|h| h.protocol));
    out["edge_version"] = json!(edge.map(|h| &h.version));
    out["dashboard_certificate"] = json!(edge.and_then(|h| h.certificate));
    out["issuer"] = json!(issuer_state(edge, now));
    out["issuer_version"] = json!(issuer.map(|s| &s.version));
    out["issuer_expires_at"] = json!(issuer.map(|s| s.expires_at));
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Listener {
    Unknown,
    Unavailable,
    TcpReachable,
    TlsFailed,
    Verified,
}

fn tls(anchor: &Anchor) -> Result<TlsConnector> {
    let mut roots = RootCertStore::empty();
    roots.add(anchor.certificate())?;
    let config = ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

async fn listener(
    ip: IpAddr,
    port: u16,
    name: Option<&str>,
    client: Option<&TlsConnector>,
) -> Listener {
    let Ok(Ok(stream)) = timeout(Duration::from_millis(350), TcpStream::connect((ip, port))).await
    else {
        return Listener::Unavailable;
    };
    // Before the first agent login no dashboard exists. Keep the evidence
    // at TCP level until an authorized name is already reserved.
    let Some(name) = name else {
        return Listener::TcpReachable;
    };
    let (Ok(name), Some(client)) = (ServerName::try_from(name.to_owned()), client) else {
        return Listener::TlsFailed;
    };
    match timeout(Duration::from_millis(650), client.connect(name, stream)).await {
        Ok(Ok(_)) => Listener::Verified,
        _ => Listener::TlsFailed,
    }
}

async fn listeners(port: u16, edge: Option<&Health>, anchor: Option<&Anchor>) -> [Listener; 2] {
    let Some(edge) = edge else {
        return [Listener::Unknown; 2];
    };
    let name = edge.dashboard.as_ref().map(|d| d.hostname.as_str());
    let client = name.and(anchor).and_then(|a| tls(a).ok());
    let (ipv4, ipv6) = tokio::join!(
        listener(Ipv4Addr::LOCALHOST.into(), port, name, client.as_ref()),
        listener(Ipv6Addr::LOCALHOST.into(), port, name, client.as_ref())
    );
    [ipv4, ipv6]
}

/// Keep a stable machine-readable reason alongside an owner or operator action.
fn problem(
    edge: Option<&Health>,
    agent: &str,
    linked: Option<bool>,
    trust: &Trust,
    listeners: [Listener; 2],
) -> Option<(&'static str, &'static str)> {
    let Some(health) = edge else {
        return Some((
            "edge_unavailable",
            "Ask the administrator to check the edge service and reconcile the installed version and policy.",
        ));
    };
    if !trust.valid {
        return Some((
            "certificate_invalid",
            "Ask the administrator to check the machine CA and system clock before trusting this installation.",
        ));
    }
    match issuer_state(edge, OffsetDateTime::now_utc().unix_timestamp()) {
        "certificate_invalid" => {
            return Some((
                "certificate_invalid",
                "Ask the administrator to check the clock and issuer certificate. An expired intermediate needs parcela install --rotate-intermediate.",
            ));
        }
        "unavailable" => {
            return Some((
                "issuer_unavailable",
                "Ask the administrator to check the issuer service. Existing certificates can work until they expire.",
            ));
        }
        _ => {}
    }
    if health.usage.is_none() {
        return Some((
            "registry_unavailable",
            "Ask the administrator to check the edge registry and applied policy revision.",
        ));
    }
    if listeners.contains(&Listener::Unavailable) {
        return Some((
            "listener_unavailable",
            "Ask the administrator to check both loopback listeners on the configured HTTPS port.",
        ));
    }
    if listeners.contains(&Listener::TlsFailed)
        || matches!(
            health.certificate,
            Some(Status::CertificateInvalid | Status::Retired | Status::Unavailable)
        )
    {
        return Some((
            "certificate_invalid",
            "The dashboard certificate could not be verified. Retry after renewal or ask the administrator to inspect the issuer and listener.",
        ));
    }
    if agent == "unresponsive" {
        return Some((
            "agent_unresponsive",
            "The user service did not respond. Check your login session and the installed version, then try again.",
        ));
    }
    if linked == Some(false) {
        return Some((
            "agent_disconnected",
            "The user service has no recent lease renewal. Retry shortly, then check parcela status.",
        ));
    }
    None
}

fn next_step(edge: Option<&Health>, account: &Account) -> &'static str {
    if let Some(usage) = edge.and_then(|h| h.usage.as_ref()) {
        if usage.runs >= account.max_runs {
            return "Run parcela status to review active runs before starting another.";
        }
        if usage.names >= account.max_names {
            return "The name limit is reached. Review stopped workspaces in parcela ui or ask the administrator for a higher limit.";
        }
        if usage.streams >= account.streams {
            return "The app stream limit is reached. Close an open stream or retry shortly.";
        }
        if usage.runs > 0 {
            return "Run parcela status to see your workspaces and local URLs.";
        }
    }
    "Run parcela up in a checkout."
}

pub(in crate::machine) async fn diagnose(machine: &Machine, account: &Account) -> Result<Value> {
    let proof = account.proof()?;
    let root = Anchor::read(Path::new(policy::ANCHOR), 0).ok();
    let trust = Trust::inspect(root.as_ref());
    let (edge, reply) = tokio::join!(
        probe_edge(machine, account, proof),
        timeout(BUDGET, probe_agent(account))
    );
    let (agent, signal) = match reply {
        Ok(Ok(reply)) => ("reachable", Some(reply)),
        Ok(Err(e))
            if e.downcast_ref::<io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                )
            }) =>
        {
            ("not_running", None)
        }
        _ => ("unresponsive", None),
    };
    let edge = edge.as_ref();
    let port = machine.local.public();
    let linked = signal
        .as_ref()
        .map(|s| s.last_renewal_ms.is_some_and(ipc::fresh));
    let probes = listeners(port, edge, root.as_ref()).await;
    let owner = OwnerReport::inspect(account);
    let problem = problem(edge, agent, linked, &trust, probes)
        .or_else(|| {
            (account.headless && agent == "not_running").then_some((
                "boot_agent_unavailable",
                "Ask the administrator to check the user service and run parcela install again.",
            ))
        })
        .or_else(|| owner.home.map(|message| ("home_unavailable", message)));
    let mut result = json!({
        "schema":1,"version":env!("CARGO_PKG_VERSION"),"cli_version":ipc::RELEASE,
        "account":account.alias,"enrollment":account.id,"https_port":port,
        "edge":if edge.is_some() {"reachable"} else {"unavailable"},
        "agent":agent, "agent_version":signal.as_ref().map(|s| &s.version),
        "agent_protocol":signal.as_ref().map(|s| s.protocol), "agent_connected":linked,
        "last_renewal_ms":signal.and_then(|s| s.last_renewal_ms), "observed_ms":ipc::stamp()?,
        "listeners":{"ipv4":probes[0],"ipv6":probes[1]}, "trust":trust,
        "ready":problem.is_none(), "reason":problem.map(|(reason, _)| reason),
        "next":problem.map_or_else(|| next_step(edge,account), |(_, remedy)| remedy),
        "capabilities":{"sharing":false,"remote_dashboard":false,"review_guests":false}
    });
    details(&mut result, machine, account, edge, owner);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::edge::protocol::{Issuer, Usage};

    #[test]
    fn a_reserved_slot_survives_loss_of_the_edge_plan() {
        for (count, ready, message) in [
            (Some(0), true, "parcela up"),
            (Some(1), true, "pending, active and closing"),
            (None, false, "workspace registry"),
        ] {
            let mut out = json!({"ready":true,"usage":{"runs":0},"next":"parcela up"});
            OwnerReport {
                home: None,
                settings: json!({"status":"configured", "personal_limit":1, "reserved_runs":count}),
            }
            .report(&mut out);
            assert_eq!(out["ready"], ready);
            assert!(out["next"].as_str().unwrap().contains(message));
        }
    }

    fn live_edge() -> Health {
        Health {
            challenge: Uuid::new_v4(),
            protocol: ipc::VERSION,
            version: ipc::RELEASE.into(),
            revision: 1,
            issuer: Some(Issuer {
                version: ipc::RELEASE.into(),
                valid_from: 1,
                expires_at: i64::MAX,
            }),
            usage: Some(Usage {
                runs: 0,
                names: 0,
                streams: 0,
                control_streams: 0,
            }),
            dashboard: None,
            certificate: None,
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            remote: None,
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            withdrawals: Default::default(),
        }
    }

    #[test]
    fn issuer_status_requires_a_live_reply_and_a_current_certificate() {
        let mut edge = live_edge();
        assert_eq!(issuer_state(None, 1), "unknown");
        assert_eq!(issuer_state(Some(&edge), 0), "certificate_invalid");
        assert_eq!(issuer_state(Some(&edge), 1), "reachable");
        assert_eq!(issuer_state(Some(&edge), i64::MAX), "certificate_invalid");
        edge.issuer = None;
        assert_eq!(issuer_state(Some(&edge), 1), "unavailable");
    }

    #[test]
    fn cold_agent_and_optional_trust_are_distinct_from_failed_required_checks() {
        let edge = live_edge();
        let trust = Trust {
            certificate: policy::ANCHOR,
            sha256: None,
            expires_at: None,
            valid: true,
            system_trusted: Some(false),
        };
        let check = |agent, linked, listeners| {
            problem(Some(&edge), agent, linked, &trust, listeners).map(|issue| issue.0)
        };
        let cold = [Listener::TcpReachable; 2];
        assert_eq!(check("not_running", None, cold), None);
        assert_eq!(
            check("unresponsive", None, cold),
            Some("agent_unresponsive")
        );
        assert_eq!(
            check("reachable", Some(false), cold),
            Some("agent_disconnected")
        );
        assert_eq!(
            check(
                "not_running",
                None,
                [Listener::TcpReachable, Listener::Unavailable]
            ),
            Some("listener_unavailable")
        );
        assert_eq!(
            check(
                "reachable",
                Some(true),
                [Listener::TlsFailed, Listener::Verified]
            ),
            Some("certificate_invalid")
        );
    }
}
