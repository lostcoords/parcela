use super::{View, safe};
use serde_json::Value;

fn expiry(seconds: &Value) -> String {
    seconds
        .as_i64()
        .and_then(|s| time::OffsetDateTime::from_unix_timestamp(s).ok())
        .map_or(String::new(), |date| {
            format!(" · expires {} UTC", date.date())
        })
}

pub(super) fn summary(view: View, report: &Value) -> String {
    let field = |key: &str| safe(report[key].as_str().unwrap_or("unknown"));
    let role = |key: &str, version: &str| {
        let state = field(key).replace('_', " ");
        let status = match state.as_str() {
            "reachable" => view.good(&state),
            "not running" if !report["headless"].as_bool().unwrap_or_default() => {
                view.dim("starts on demand")
            }
            _ => view.warn(&state),
        };
        match report[version].as_str() {
            Some(v) => format!("{status} · {}", safe(v)),
            None => status,
        }
    };
    let listener = |key: &str| match report["listeners"][key].as_str() {
        Some("verified") => view.good("TLS verified"),
        Some("tcp_reachable") => view.warn("TCP only"),
        Some("tls_failed") => view.bad("TLS failed"),
        Some("unavailable") => view.bad("unavailable"),
        _ => view.warn("unknown"),
    };
    let state = if report["ready"] == true {
        view.good("Ready")
    } else {
        view.bad("Needs attention")
    };
    let mut lines = vec![format!(
        "{}  {state}",
        view.title(&format!("Parcela {}", field("cli_version")))
    )];
    if let Some(problem) = report["reason"].as_str() {
        lines.push(view.bad(&safe(problem)));
        lines.push(field("next"));
    }
    let boot = if report["headless"] == true {
        " · starts at boot"
    } else {
        ""
    };
    lines.push(view.fields(&[
        ("Account", field("account")),
        (
            "User service",
            format!("{}{boot}", role("agent", "agent_version")),
        ),
        ("HTTPS proxy", role("edge", "edge_version")),
        (
            "IPv4",
            format!("127.0.0.1:{}  {}", report["https_port"], listener("ipv4")),
        ),
        (
            "IPv6",
            format!("[::1]:{}  {}", report["https_port"], listener("ipv6")),
        ),
        (
            "Issuer",
            format!(
                "{}{}",
                role("issuer", "issuer_version"),
                expiry(&report["issuer_expires_at"])
            ),
        ),
        (
            "Policy",
            format!(
                "Revision {} · protocol {}",
                report["revision"], report["protocol"]
            ),
        ),
    ]));

    let trust = &report["trust"];
    let trusted = match trust["system_trusted"].as_bool() {
        Some(true) => view.good("trusted by the system"),
        Some(false) => view.warn("not in system trust"),
        None => view.warn("system trust unknown"),
    };
    lines.push(format!("\n{}", view.title("Local certificate authority")));
    lines.push(view.fields(&[
        (
            "Root CA",
            format!("{trusted}{}", expiry(&trust["expires_at"])),
        ),
        (
            "SHA-256",
            safe(trust["sha256"].as_str().unwrap_or("unavailable")),
        ),
    ]));
    if trust["system_trusted"] == false && trust["valid"] == true {
        lines.push(format!(
            "  Export with {} or review system trust with {}.",
            view.accent("parcela trust --export"),
            view.accent("parcela trust")
        ));
    }

    let count = |key: &str, limit: &str| {
        let show = |n: &Value| n.as_u64().map_or_else(|| "?".to_owned(), |n| n.to_string());
        format!("{} / {}", show(&report["usage"][key]), show(&report[limit]))
    };
    let mut usage = vec![
        ("Runs", count("runs", "max_runs")),
        ("Names", count("names", "max_names")),
        ("App streams", count("streams", "streams")),
        ("UI streams", count("control_streams", "control_streams")),
    ];
    let settings = &report["account_settings"];
    if settings["status"] == "configured" {
        usage.push((
            "Personal limit",
            format!("{} active runs", settings["max_runs"]),
        ));
        usage.push((
            "New data",
            if settings["data_location"] == "home" {
                "Your home directory"
            } else {
                "Installation state"
            }
            .into(),
        ));
    }
    if let Some(limit) = settings["personal_limit"].as_u64() {
        let used = settings["reserved_runs"]
            .as_u64()
            .map_or_else(|| "?".to_owned(), |n| n.to_string());
        usage.push((
            "Reserved",
            format!("{used} / {limit} personal slots including pending and closing runs"),
        ));
    }
    lines.push(format!("\n{}", view.title("Usage")));
    lines.push(view.fields(&usage));

    let mut access = Vec::new();
    if let Some(link) = report["lan"].as_object() {
        access.push((
            "LAN",
            format!(
                "{} ({}) · approve each visitor in parcela ui",
                safe(link["interface"].as_str().unwrap_or("unknown")),
                safe(link["address"].as_str().unwrap_or("unknown"))
            ),
        ));
    }
    if let Some(host) = report["review_inbox"]["host"].as_str() {
        access.push((
            "PR inbox",
            format!(
                "https://{}/ · sign in with GitHub from an assigned device",
                safe(host)
            ),
        ));
    }
    if let Some(names) = report["tailnet_apps"].as_str() {
        access.push((
            "Private apps",
            format!(
                "{} · share a running service with parcela share tailnet",
                safe(names)
            ),
        ));
    }
    if let Some(remote) = report.get("remote_dashboard").filter(|r| r.is_object()) {
        let certificate = &remote["certificate"];
        let validity = match certificate["state"].as_str() {
            Some("ready") => view.good("valid"),
            Some("renewal_pending") => view.warn("valid, renewal pending"),
            Some("certificate_invalid") => view.bad("invalid"),
            _ => view.warn("unavailable"),
        };
        access.push((
            "Private access",
            if remote["ready"] == true {
                view.good("Ready")
            } else {
                view.warn("Unavailable")
            },
        ));
        access.push((
            "Private TLS",
            format!("{validity}{}", expiry(&certificate["expires_at"])),
        ));
        if remote["ready"] == true
            && let Some(url) = remote["url"].as_str()
        {
            access.push(("Dashboard", view.accent(&safe(url))));
            access.push((
                "First visit",
                "Run parcela ui --pair here and approve your browser.".into(),
            ));
        } else {
            let problem = match remote["reason"].as_str() {
                Some("private_agent_unavailable") => {
                    "The user service has not connected. Check the boot service and credential store."
                }
                Some("certificate_unavailable") => {
                    "The device certificate is unavailable. Check HTTPS approval and issuance."
                }
                _ => {
                    "The private device is unavailable. Check the proxy, device enrollment and network access."
                }
            };
            access.push(("Dashboard", view.warn(problem)));
        }
    } else {
        access.push((
            "Dashboard",
            "Local only. Run parcela ui on this host.".into(),
        ));
    }
    if report["lan"].is_null() && report["tailnet_apps"].is_null() {
        access.push(("App sharing", "Disabled".into()));
    }
    lines.push(format!("\n{}", view.title("Access")));
    lines.push(view.fields(&access));
    if let Some(withdrawals) = report["private_withdrawals"].as_object() {
        for (name, reason) in withdrawals {
            lines.push(format!(
                "  {}  {}",
                safe(name),
                view.warn(&safe(reason.as_str().unwrap_or("unknown")))
            ));
        }
    }
    if let Some(warnings) = report["warnings"].as_array() {
        for message in warnings.iter().filter_map(Value::as_str) {
            lines.push(view.warn(&safe(message)));
        }
    }
    if report["reason"].is_null() && report["next"].is_string() {
        lines.push(format!("\n{}", field("next")));
    }
    lines.join("\n")
}

#[test]
fn private_dashboard_health_distinguishes_device_tls_from_loopback() {
    let view = View {
        width: 100,
        color: false,
    };
    let mut report = serde_json::json!({"ready":true, "remote_dashboard":{
        "ready":true,"url":"https://parcela.example/","certificate":{"state":"renewal_pending","expires_at":1800000000}
    }});
    let output = summary(view, &report);
    assert!(
        output.contains("Private TLS")
            && output.contains("renewal pending")
            && output.contains("2027-01-15 UTC")
            && output.contains("https://parcela.example/")
    );
    report["remote_dashboard"]["ready"] = false.into();
    report["remote_dashboard"]["reason"] = "certificate_unavailable".into();
    let output = summary(view, &report);
    assert!(!output.contains("https://parcela.example/") && !output.contains("ui --pair"));
}
