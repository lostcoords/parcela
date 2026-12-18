//! Human renderings of command results. JSON output never passes through here.
use super::output::{Style, cell, table, url_of};
use serde_json::Value;

pub fn unavailable_domains(row: &Value) -> String {
    row["live"]["unavailable_domains"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|domain| {
            format!(
                "  {} unavailable on 127.0.0.1:{}; proxy will retry\n",
                cell(&domain["name"]),
                cell(&domain["port"])
            )
        })
        .collect()
}

fn unavailable_shares(row: &Value) -> String {
    let mut notice = unavailable_domains(row);
    for route in row["live"]["endpoints"]
        .as_object()
        .into_iter()
        .flat_map(|e| e.values())
        .flat_map(|e| e["routes"].as_array().into_iter().flatten())
    {
        if let Some(reason) = route["reason"].as_str() {
            notice.push_str(&format!(
                "  {} · {}. Run parcela doctor for details.\n",
                cell(&route["authority"]),
                reason.replace('_', " ")
            ));
        }
    }
    if row["live"]["tailscale_published"] == false {
        notice
            .push_str("  Tailscale routes unavailable. Check publisher status and the proxy log\n");
    }
    notice
}

fn expiry(row: &Value) -> String {
    let live = &row["live"];
    let Some(end) = live["expires_at_unix_ms"].as_u64() else {
        return String::new();
    };
    let remaining = end
        .saturating_sub(live["checked_at_unix_ms"].as_u64().unwrap_or_default())
        .div_ceil(1000);
    format!("  Preview expires in {remaining}s\n")
}

pub fn status(row: &Value, style: &Style) -> String {
    let workspace = &row["workspace"];
    let mut text = format!(
        "{} {}  {}\n  {}\n",
        style.bold(&cell(&workspace["project_id"])),
        cell(&workspace["label"]),
        style.state(&cell(&row["state"])),
        style.url(&url_of(row)),
    );
    let endpoints = row["live"]["endpoints"].as_object();
    let shared = |endpoint: &Value| -> Vec<String> {
        endpoint["shared"]
            .as_array()
            .into_iter()
            .flatten()
            .map(cell)
            .collect()
    };
    if let Some(endpoints) = endpoints.filter(|endpoints| endpoints.len() > 1) {
        let rows: Vec<Vec<String>> = endpoints
            .iter()
            .flat_map(|(service, endpoint)| {
                let state = if endpoint["http_ready"] == true {
                    style.state("ready")
                } else {
                    style.state("unhealthy")
                };
                std::iter::once(vec![
                    format!("  {service}"),
                    state,
                    cell(&endpoint["public_url"]),
                ])
                .chain(
                    shared(endpoint)
                        .into_iter()
                        .map(|url| vec![String::new(), String::new(), url]),
                )
            })
            .collect();
        text.push_str(&table(&["  SERVICE", "HTTP", "URL"], &rows));
    } else {
        for url in endpoints
            .into_iter()
            .flat_map(|endpoints| endpoints.values())
            .flat_map(shared)
        {
            text.push_str(&format!("  {}\n", style.url(&url)));
        }
    }
    text.push_str(&expiry(row));
    text.push_str(&unavailable_shares(row));
    let processes: Vec<Vec<String>> = row["processes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|process| {
            vec![
                format!("  {}", cell(&process["name"])),
                style.state(&cell(&process["state"])),
                cell(&process["pid"]),
            ]
        })
        .collect();
    if !processes.is_empty() {
        text.push_str(&table(&["  PROCESS", "STATE", "PID"], &processes));
    }
    if let Some(git) = parcela::project::discovery::git_label(row) {
        text.push_str(&format!("  Git {git}\n"));
    }
    if row["source_exists"] == false {
        text.push_str("  Checkout missing. Check whether it was moved or removed.\n");
    }
    let session = &row["recorded_session"];
    if session["status"] != "stopped" {
        text.push_str(&ports(&session["ports"]));
    }
    text.push_str(&format!(
        "  {}\n",
        style.dim(&format!(
            "path {}",
            super::output::home(&cell(&workspace["source"]))
        ))
    ));
    text
}

/// One line per named port: the name, its number and the variable that carries it.
fn ports(value: &Value) -> String {
    let ports = value.as_object().into_iter().flatten();
    let width = ports
        .clone()
        .map(|(name, _)| name.len() + 2)
        .max()
        .unwrap_or(0)
        .max(10);
    ports
        .map(|(name, port)| {
            format!(
                "  {name:<width$}{:<7}{}\n",
                cell(port),
                parcela::project::config::port_variable(name)
            )
        })
        .collect()
}

pub fn context(value: &Value, style: &Style) -> String {
    let workspace = &value["workspace"];
    let mut text = format!(
        "{} {}  {}  {}\n",
        style.bold(&cell(&workspace["project_id"])),
        cell(&workspace["label"]),
        cell(&workspace["role"]),
        cell(&value["state"]),
    );
    let names = |array: &Value| {
        array
            .as_array()
            .into_iter()
            .flatten()
            .map(cell)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let services = value["services"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, service)| {
            vec![
                name.clone(),
                cell(&service["readiness"]),
                names(&service["depends_on"]),
                style.url(&cell(&value["planned_urls"][name])),
            ]
        })
        .collect::<Vec<_>>();
    text.push_str(&table(
        &["SERVICE", "CHECK", "DEPENDS ON", "PLANNED URL"],
        &services,
    ));
    for (name, deps) in value["hooks"].as_object().into_iter().flatten() {
        let deps = names(deps);
        text.push_str(&format!(
            "  hook      {name}{}\n",
            if deps.is_empty() {
                String::new()
            } else {
                format!(" after {deps}")
            }
        ));
    }
    for (label, key) in [("tasks", "tasks"), ("named", "named_ports")] {
        let list = names(&value[key]);
        if !list.is_empty() {
            text.push_str(&format!("  {label:<10}{list}\n"));
        }
    }
    text.push_str(&format!(
        "  ports     at least {} of {} configured backend ports per run\n",
        value["minimum_backend_ports"], value["backend_range_size"]
    ));
    let assigned = ports(&value["ports"]);
    if !assigned.is_empty() {
        text.push_str("  Latest run (ports may change on restart)\n");
        text.push_str(&assigned);
    }
    if let Some(limit) = value["environment_limit"].as_u64() {
        text.push_str(&format!(
            "  capacity  {} of {limit} environment slots in use\n",
            value["active_environments"]
        ));
    }
    if value["env_command"] == true {
        text.push_str("  host      env.command is configured\n");
    }
    text.push_str(&format!(
        "  path      {}\n",
        super::output::home(&cell(&workspace["source"]))
    ));
    if workspace["id"].is_string() {
        text.push_str(&format!(
            "  runtime   {}\n  id        {}\n",
            cell(&value["runtime_dir"]),
            cell(&workspace["id"])
        ));
    }
    text
}

/// How people refer to an environment: the project for its primary checkout, else the preview name.
pub fn name(workspace: &Value) -> String {
    if workspace["role"] == "primary" {
        cell(&workspace["project_id"])
    } else {
        format!(
            "{} ({})",
            cell(&workspace["label"]),
            cell(&workspace["project_id"])
        )
    }
}

pub fn down(value: &Value, label: &str, style: &Style) -> String {
    if value["released_stale"] == true {
        format!(
            "{} Released the previous run’s reservation for {label}\n",
            style.ok()
        )
    } else if value["already_stopped"] == true {
        format!("{} {label} is not running\n", style.ok())
    } else {
        format!("{} Stopped {label}\n", style.ok())
    }
}

pub fn started(value: &Value, style: &Style) -> String {
    let url = cell(&value["session"]["public_url"]);
    let already = if value["already_running"] == true {
        " already"
    } else {
        ""
    };
    let mut text = if value["session"]["public_url"].is_null() {
        format!(
            "{} {} is{already} running (no HTTP services)\n",
            style.ok(),
            name(&value["workspace"])
        )
    } else {
        format!(
            "{} {} is{already} running at {}\n",
            style.ok(),
            name(&value["workspace"]),
            style.url(&url)
        )
    };
    text.push_str(&expiry(value));
    text.push_str(&unavailable_shares(value));
    let live = &value["live"]["endpoints"];
    let (main, others): (Vec<&Value>, Vec<&Value>) = value["session"]["endpoints"]
        .as_array()
        .into_iter()
        .flatten()
        .partition(|endpoint| endpoint["public_url"].as_str() == Some(url.as_str()));
    for endpoint in main.into_iter().chain(others) {
        let service = cell(&endpoint["service"]);
        if endpoint["public_url"].as_str() != Some(url.as_str()) {
            text.push_str(&format!(
                "  {service:<10}{}\n",
                style.url(&cell(&endpoint["public_url"]))
            ));
        }
        for shared in live[&service]["shared"].as_array().into_iter().flatten() {
            text.push_str(&format!("  {:<10}{}\n", "", style.url(&cell(shared))));
        }
    }
    text.push_str(&format!(
        "\n  {}    show service output\n  {}  check health\n  {}    stop it\n",
        style.bold("parcela logs"),
        style.bold("parcela status"),
        style.bold("parcela down"),
    ));
    text
}

pub fn recovered(value: &Value, style: &Style) -> String {
    if value["state"] == "stopped" {
        format!("{} Stopped\n", style.ok())
    } else {
        format!(
            "{} Reattached at {}\n",
            style.ok(),
            style.url(&cell(&value["session"]["public_url"]))
        )
    }
}

pub fn app_inbox(value: &Value) -> String {
    let mut text = format!(
        "{} · Open pull requests (read only)\n",
        cell(&value["repository"])
    );
    let rows = value["pulls"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|pr| {
            vec![
                format!("#{}", cell(&pr["number"])),
                if pr["draft"] == true { "draft" } else { "open" }.to_owned(),
                cell(&pr["source"]),
                cell(&pr["head_sha"]).chars().take(10).collect(),
                cell(&pr["title"]),
            ]
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        text.push_str("No open pull requests.\n");
    } else {
        text.push_str(&table(&["PR", "State", "Source", "Commit", "Title"], &rows));
    }
    text
}

pub fn proxy_status(value: &Value, style: &Style) -> String {
    let listening = cell(&value["listening"]);
    let mut text = if value["running"] == true {
        let already = if value["already_running"] == true {
            " (already running)"
        } else {
            ""
        };
        format!(
            "{} Server running{already}: {listening}\n  {:<9}{}\n  {:<9}{} (Caddy {})\n  {:<9}Parcela {}\n",
            style.ok(),
            "urls",
            style.url(&cell(&value["url"])),
            "pid",
            cell(&value["pid"]),
            cell(&value["caddy_pid"]),
            "version",
            cell(&value["version"]),
        )
    } else {
        let mut text = format!("{} Server not running ({listening})\n", style.bad());
        if let Some(error) = value["error"].as_str() {
            text.push_str(&format!("  {:<9}{error}\n", "problem"));
        }
        text
    };
    text.push_str(&format!(
        "  {:<9}UID {}\n  {:<9}{}\n  {:<9}{}\n",
        "account",
        cell(&value["account"]["uid"]),
        "state",
        cell(&value["account"]["state_dir"]),
        "log",
        cell(&value["log"])
    ));
    if value["running"] != true {
        if value["error"].is_null() {
            text.push_str("  Starts automatically with HTTP environments or `parcela ui`.\n");
            text.push_str(&format!(
                "  Start now with {}\n",
                style.bold("parcela server start")
            ));
        }
        return text;
    }
    text.push_str(&format!(
        "  {:<9}{} (sign in with {})\n",
        "dashboard",
        style.url(&cell(&value["dashboard_url"])),
        style.bold("parcela ui")
    ));
    if let Some(warning) = value["version_warning"].as_str() {
        text.push_str(&format!("  {} {warning}\n", style.bad()));
    }
    if value["trusted"] != true {
        text.push_str(&format!(
            "  {}\n",
            style.dim("Run `parcela trust` to trust these URLs")
        ));
    }
    text
}

pub fn proxy_stopped(value: &Value, style: &Style) -> String {
    if value["stopped"] == true {
        format!("{} Stopped the server\n", style.ok())
    } else {
        format!("{} The server is not running\n", style.ok())
    }
}

/// Disk space in decimal units, as Finder and `df -H` show it.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// How long ago a time in seconds since the epoch was, to the largest whole unit.
pub fn ago(seconds: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |now| now.as_secs() as i64);
    let elapsed = (now - seconds).max(0);
    let (count, unit) = match elapsed {
        0..60 => return "just now".into(),
        60..3600 => (elapsed / 60, "minute"),
        3600..86400 => (elapsed / 3600, "hour"),
        _ => (elapsed / 86400, "day"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_ages_read_at_a_glance() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(16_384), "16.4 kB");
        assert_eq!(size(18_200_000_000), "18.2 GB");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert_eq!(ago(now), "just now");
        assert_eq!(ago(now - 3600), "1 hour ago");
        assert_eq!(ago(now - 12 * 86400), "12 days ago");
    }
}
