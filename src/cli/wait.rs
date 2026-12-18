//! Observe one registered run. Never start it or follow a replacement run.
use super::{output::Output, render};
use anyhow::{Result, bail};
use parcela::{
    environment::lifecycle,
    state::registry::{Registry, Workspace},
};
use serde_json::{Value, json};
use std::{
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

pub(super) fn run(
    registry: Registry,
    workspace: Workspace,
    seconds: u64,
    out: Output,
) -> Result<i32> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut row = json!({"workspace":workspace, "state":"unknown"});
    // A hung socket connect or a blocked registry read can outlast a read timeout.
    // Keep the CLI's deadline independent of the probe. This command exits after
    // printing one result, even if its read-only worker is still blocked.
    let (send, receive) = mpsc::sync_channel(0);
    thread::spawn(move || {
        while Instant::now() < deadline {
            // The receiver enforces the overall deadline. Shrinking the final
            // socket timeout can overwrite a confirmed startup with "unknown"
            // when the last probe has only a few milliseconds left to run.
            let probe = lifecycle::inventory_status(&registry, &workspace, Duration::from_secs(2));
            if send.send(probe).is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(250));
        }
    });
    let code = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break 124;
        }
        match receive.recv_timeout(remaining) {
            Ok(_) if Instant::now() >= deadline => break 124,
            Ok(result) => row = result?,
            Err(RecvTimeoutError::Timeout) => break 124,
            Err(RecvTimeoutError::Disconnected) if Instant::now() >= deadline => break 124,
            Err(RecvTimeoutError::Disconnected) => bail!("readiness observer stopped unexpectedly"),
        }
        let generation = &row["recorded_session"]["generation"];
        if !generation.is_null() && *generation != row["workspace"]["generation"] {
            row = json!({"workspace":row["workspace"],"state":"replaced"});
            break 1;
        }
        match row["state"].as_str() {
            Some("ready") => break 0,
            Some("starting" | "unhealthy" | "unknown") => continue,
            _ => break 1,
        }
    };
    // Keep a stable shape even if the first probe never answered. Exclude owner credentials.
    let mut report = json!({
        "workspace": row["workspace"], "state": row["state"], "url": row["url"],
        "ready": code == 0, "timed_out": code == 124, "live": row["live"],
        "processes": row["processes"].as_array().map(Vec::as_slice).unwrap_or_default(),
        "diagnostic": row["diagnostic"],
    });
    if code != 0 {
        let detail = explain(&row);
        let message = if code == 124 {
            format!("Timed out after {seconds}s. {detail}")
        } else {
            detail
        };
        report["diagnostic"] = json!(message);
        if out == Output::Human {
            parcela::paint::Paint::note(&message);
        }
    }
    out.emit(&report, |style| render::status(&report, style))?;
    Ok(code)
}

fn explain(row: &Value) -> String {
    let id = row["workspace"]["id"].as_str().unwrap_or_default();
    let cmd = format!("parcela -w {id}");
    match row["state"].as_str() {
        Some("stopped") => {
            return format!(
                "No active run. Check `{cmd} logs` for startup errors or start it with `{cmd} up --detach --no-share`."
            );
        }
        Some("stopping") => return format!("Shutdown is in progress. Check `{cmd} status`."),
        Some("replaced") => {
            return format!(
                "The original run was replaced. Inspect `{cmd} status` before waiting again."
            );
        }
        Some("interrupted" | "unknown") => {
            let detail = row["diagnostic"]
                .as_str()
                .unwrap_or("No reply from the supervisor.");
            return format!("{detail} Check `{cmd} status`.");
        }
        _ => {}
    }
    for process in row["processes"].as_array().into_iter().flatten() {
        if process["state"] == "running"
            && let Some(name @ ("setup" | "prestart")) = process["name"].as_str()
        {
            return format!("The {name} hook is running. Check `{cmd} logs {name}`.");
        }
    }
    let live = &row["live"];
    for (name, endpoint) in live["endpoints"].as_object().into_iter().flatten() {
        if endpoint["http_ready"] == true {
            continue;
        }
        let reason = if endpoint["listener_owned"] == false {
            format!(
                "has no verified listener on port {}",
                endpoint["backend_port"]
            )
        } else if let Some(status) = endpoint["failed_http_status"].as_u64() {
            format!("health check returned HTTP {status}")
        } else {
            "has no successful HTTP health check".to_owned()
        };
        return format!("{name} {reason}. Check `{cmd} logs {name}`.");
    }
    if row["state"] == "unhealthy" && live["route_published"] == false {
        return "The proxy route is unavailable. Check `parcela server status`.".into();
    }
    format!("Startup is still pending. Inspect `{cmd} logs` for hooks and service checks.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_diagnostics_name_the_blocking_hook_or_http_check() {
        let mut row = json!({
            "workspace": {"id": "test-id"}, "state": "starting",
            "processes": [{"name": "prestart", "state": "running"}],
            "live": {"endpoints": {"web": {"listener_owned": true, "http_ready":false, "failed_http_status":503}}}
        });
        assert!(explain(&row).contains("logs prestart"));
        row["processes"][0]["state"] = json!("completed");
        let detail = explain(&row);
        assert!(detail.contains("web health check returned HTTP 503"));
        assert!(detail.contains("parcela -w test-id logs web"));
    }
}
