//! Per-service grants and private control devices have distinct lifetimes.
use super::{View, safe};
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
use anyhow::{Context, Result, bail};
use serde_json::Value;

pub(super) fn launch(view: View, response: &Value, ssh: bool, private: bool) -> String {
    let link = safe(response["launch"].as_str().unwrap_or_default());
    let mut lines = vec![
        view.title("Local dashboard"),
        String::new(),
        view.accent(&link),
        String::new(),
    ];
    let lifetime = response["expires_in"]
        .as_u64()
        .map(|s| format!(" It expires in {s} seconds."))
        .unwrap_or_default();
    lines.push(format!(
        "Open this one-use link on the host running Parcela.{lifetime}"
    ));
    lines.push(view.warn("Keep this sign-in link private."));
    if ssh {
        lines.push("Over SSH, .localhost points to the computer running your browser.".into());
    }
    if private {
        lines.push(format!(
            "For another device, check {} and run {} here.",
            view.accent("parcela doctor"),
            view.accent("parcela ui --pair")
        ));
    } else if ssh {
        lines.push("This account has no private dashboard configured.".into());
    }
    lines.join("\n")
}

fn expiry(value: &Value) -> String {
    value
        .as_i64()
        .and_then(|s| time::OffsetDateTime::from_unix_timestamp(s).ok())
        .map(|d| {
            format!(
                "{} {:02}:{:02}:{:02} UTC",
                d.date(),
                d.hour(),
                d.minute(),
                d.second()
            )
        })
        .unwrap_or_default()
}

pub(super) fn grant(view: View, value: &Value, share: &Value) -> Vec<String> {
    let get = |key: &str| share[key].as_str().unwrap_or("");
    let status = safe(get("state"));
    let state = match get("state") {
        "published" => view.good(&status),
        "verifying" | "announcing" => view.warn(&status),
        _ => view.bad(&status),
    };
    let mut lines = vec![format!(
        "  {}  {}  {state}",
        view.title(&safe(get("service"))),
        safe(get("audience"))
    )];
    if !get("url").is_empty() {
        let url = safe(get("url"));
        lines.push(format!(
            "  {}",
            if get("state") == "published" {
                view.accent(&url)
            } else {
                view.dim(&url)
            }
        ));
    }
    let until = expiry(&share["expires_at"]);
    if !until.is_empty() {
        lines.push(format!("  Grant expires {until}"));
    }
    if let (Some(workspace), Some(run), Some(grant)) = (
        value["workspace"].as_str(),
        share["run"].as_str(),
        share["id"].as_str(),
    ) {
        // Preserve the run restriction even when the URL or label is reused.
        lines.push(format!(
            "  {}",
            view.accent(&format!(
                "parcela -w {} unshare --grant {} --if-run {}",
                safe(workspace),
                safe(grant),
                safe(run)
            ))
        ));
    }
    if let Some(certificate) = share.get("certificate") {
        lines.push(format!(
            "  App certificate expires {}",
            expiry(&certificate["expires_at"])
        ));
        if certificate["state"] == "renewal_pending" {
            lines.push("  Renewal pending. Ask the administrator to check the replacement certificate and key before expiry.".into());
        }
    }
    let hint = match get("state") {
        "published" => {
            "Compare visitor codes under Browser access in parcela ui. Check the app in the visitor browser."
        }
        "verifying" => {
            "Checking the device, private route and HTTPS. Wait for published in parcela status."
        }
        "private_route_timeout"
        | "private_route_lost"
        | "private_route_unavailable"
        | "device_unavailable" => {
            "Check the private device and DNS assignment with the administrator, then share again."
        }
        "private_certificate_unavailable" => {
            "Check the exact private name, certificate chain and validity with the administrator."
        }
        "private_dns_unavailable" => {
            "Ask the administrator to check that this name resolves only to the embedded device, then share again."
        }
        "service_approval_required" => {
            "Ask the administrator to check approval of this exact Service, TCP 443, the assigned IPs and the sole device host."
        }
        "mdns_withdrawal_pending" | "tailnet_withdrawal_pending" | "drain_pending" => {
            lines.push(format!(
                "  Admission has closed. Recheck with parcela -w {} status. For this grant only, open parcela ui and choose Manage access, then Clear notice.",
                safe(value["workspace"].as_str().unwrap_or_default())
            ));
            return lines;
        }
        "tailnet_withdrawal_failed" => {
            "The private advertisement could not be withdrawn. Ask the administrator to check the device before retrying."
        }
        "announcing" => "Waiting for mDNS. Check parcela status before sharing the link.",
        "mdns_conflict" => {
            "Another device uses this name. End access and resolve the conflict before sharing again."
        }
        "mdns_unavailable" | "mdns_timeout" => {
            "Check Avahi on the selected interface, then share again."
        }
        "lan_interface_lost" => "Check the installed LAN address, then share again.",
        _ => "Access ended. Share again to issue a new grant.",
    };
    lines.push(format!("  {hint}"));
    lines
}

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub(super) fn devices(view: View, value: &Value) -> Result<String> {
    if let Some(node) = value["revoked"].as_str() {
        return Ok(view.good(&format!("Revoked control device {}.", safe(node))));
    }
    if let Some(node) = value["suspended"].as_str() {
        let next = value["next"]
            .as_str()
            .context("missing removal instructions")?;
        return Ok(format!(
            "{}\n{}",
            view.warn(&format!(
                "Suspended {} locally. Removal is pending.",
                safe(node)
            )),
            safe(next)
        ));
    }
    let url = value["dashboard"]
        .as_str()
        .context("missing dashboard address")?;
    let mut lines = vec![format!(
        "{}  {}",
        view.title("Private dashboard"),
        view.accent(&safe(url))
    )];
    if value["connected"] != true {
        lines.push("Control channel disconnected. Showing saved approvals only.".into());
    }
    let devices = value["devices"]
        .as_array()
        .context("missing device inventory")?;
    if devices.is_empty() {
        lines.push("No saved devices.".into());
    }
    let mut rows = Vec::new();
    let mut suspended = false;
    for device in devices {
        let node = device["node"].as_str().context("missing device")?;
        let state = if device["active"] == true {
            view.good("approved")
        } else {
            suspended = true;
            view.warn("suspended")
        };
        rows.push([safe(node), device["user"].to_string(), state]);
    }
    if !rows.is_empty() {
        lines.push(view.list(["Device", "User", "Status"], &rows));
    }
    if suspended {
        lines.push(
            "With the control channel connected, run parcela ui --revoke NODE to finish removal."
                .into(),
        );
    }
    if let Some(history) = value["history"].as_array().filter(|h| !h.is_empty()) {
        lines.push(format!("\n{}", view.title("Recent decisions")));
        let mut decisions = Vec::new();
        for event in history.iter().rev() {
            let timestamp = event["at_unix"].as_i64().context("missing decision time")?;
            let time = time::OffsetDateTime::from_unix_timestamp(timestamp)?;
            let node = event["node"].as_str().context("missing device")?;
            let decision = match event["decision"].as_str() {
                Some("owner_suspended") => "owner requested revocation",
                Some("identity_lost") => "peer identity lost",
                Some("edge_suspended") => "approval suspended by the edge",
                Some("removed") => "credential removed",
                _ => bail!("unknown control device decision"),
            };
            decisions.push([
                format!(
                    "{} {:02}:{:02}:{:02}",
                    time.date(),
                    time.hour(),
                    time.minute(),
                    time.second()
                ),
                safe(node),
                event["user"].to_string(),
                decision.to_owned(),
            ]);
        }
        lines.push(view.list(["Time (UTC)", "Device", "User", "Decision"], &decisions));
    }
    Ok(lines.join("\n"))
}
