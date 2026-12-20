//! Workspace and checkout views. The same status object serves the CLI and
//! dashboard. Never reconstruct a mutating command from a display name.
use super::{View, safe, view::columns};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn field(value: &Value, key: &str) -> String {
    safe(value[key].as_str().unwrap_or_default())
}

fn directory(value: &Value, full: bool) -> String {
    let path = value["path"].as_str().unwrap_or_default();
    if !full && let Some(home) = std::env::var_os("HOME") {
        let home = Path::new(&home);
        if home.is_absolute()
            && home.parent().is_some()
            && let Ok(relative) = Path::new(path).strip_prefix(home)
        {
            return safe(&Path::new("~").join(relative).to_string_lossy());
        }
    }
    safe(path)
}

fn state(view: View, raw: &str) -> String {
    let mut name = safe(raw).replace('_', " ");
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    match raw {
        "ready" | "running" | "published" | "registered" => view.good(&format!("● {name}")),
        "failed" | "error" | "unavailable" | "unhealthy" | "uncertain" | "missing" => {
            view.bad(&format!("! {name}"))
        }
        "stopped" | "completed" | "unregistered" | "unconfigured" => view.dim(&name),
        "" => view.dim("—"),
        _ => view.warn(&name),
    }
}

fn local_url(view: View, ep: &Value) -> String {
    if ep["route"] == "published" && ep["url"].is_string() {
        view.accent(&field(ep, "url"))
    } else if ep["route"] == "stopped" {
        view.dim("—")
    } else {
        state(view, ep["route"].as_str().unwrap_or("unknown"))
    }
}

fn overview(view: View, items: &[Value]) -> String {
    let ready = items.iter().filter(|w| w["ready"] == true).count();
    let total = items.len();
    let noun = if total == 1 {
        "workspace"
    } else {
        "workspaces"
    };
    let heading = format!(
        "{}  {}",
        view.title(&format!("{total} {noun}")),
        view.dim(&format!("{ready} ready"))
    );
    let mut list = Vec::new();
    for w in items {
        let name = view.title(&field(w, "name"));
        let status = state(view, w["state"].as_str().unwrap_or_default());
        let endpoints = rows(w, "endpoints");
        if endpoints.is_empty() {
            let workers = rows(w, "services")
                .iter()
                .filter(|s| s["status"] != "completed")
                .map(|s| field(s, "name"))
                .collect::<Vec<_>>()
                .join(", ");
            let service = if workers.is_empty() {
                "—".into()
            } else {
                workers
            };
            list.push([name, status, service, "—".into()]);
        } else {
            for (i, ep) in endpoints.iter().enumerate() {
                let (label, value) = if i == 0 {
                    (name.clone(), status.clone())
                } else {
                    Default::default()
                };
                list.push([label, value, field(ep, "service"), local_url(view, ep)]);
            }
        }
    }
    if let Some(table) = view.table(["Workspace", "Status", "Service", "Local URL"], &list) {
        return format!("{heading}\n\n{table}");
    }
    // Keep a URL on its own line when it would wrap inside a table.
    let mut lines = vec![heading];
    for w in items {
        lines.push(String::new());
        if rows(w, "endpoints").is_empty() {
            lines.push(single(view, w, false));
            continue;
        }
        lines.push(header(view, w));
        for ep in rows(w, "endpoints") {
            let url = local_url(view, ep);
            let service = field(ep, "service");
            let sep = if columns(&url) + columns(&service) + 4 > view.width {
                "\n  "
            } else {
                "  "
            };
            lines.push(format!("  {service}{sep}{url}"));
        }
    }
    lines.join("\n")
}

fn header(view: View, w: &Value) -> String {
    let name = view.title(&field(w, "name"));
    let status = state(view, w["state"].as_str().unwrap_or_default());
    if columns(&name) + columns(&status) + 2 > view.width {
        format!("{name}\n  {status}")
    } else {
        format!("{name}  {status}")
    }
}

fn single(view: View, w: &Value, verbose: bool) -> String {
    let mut lines = vec![header(view, w)];
    if verbose {
        let mut fields = vec![
            ("Directory", directory(w, true)),
            ("Workspace ID", field(w, "workspace")),
        ];
        if let Some(run) = w["run"].as_str() {
            fields.push((
                if w["active"] == true {
                    "Run ID"
                } else {
                    "Last run ID"
                },
                safe(run),
            ));
        }
        if let Some(path) = w["environment_file"].as_str() {
            fields.push(("Inputs", safe(path)));
        }
        lines.push(view.fields(&fields));
    } else if w["path"].is_string() {
        lines.push(format!("  {}", view.dim(&directory(w, false))));
    }
    let endpoints = rows(w, "endpoints");
    if !verbose && w["state"] == "stopped" && w["active"] == false {
        return lines.join("\n");
    }
    let services = rows(w, "services");
    let mut list = Vec::new();
    for service in services {
        let ep = endpoints.iter().find(|ep| ep["service"] == service["name"]);
        if !verbose && service["status"] == "completed" && ep.is_none() {
            continue;
        }
        let name = field(service, "name");
        let label = state(view, service["status"].as_str().unwrap_or_default());
        let address = ep.map_or_else(|| view.dim("—"), |e| local_url(view, e));
        list.push([name, label, address]);
    }
    // A partial report can have confirmed routes without process details.
    for ep in endpoints {
        if !services.iter().any(|s| s["name"] == ep["service"]) {
            list.push([field(ep, "service"), view.dim("—"), local_url(view, ep)]);
        }
    }
    if !list.is_empty() {
        lines.push(String::new());
        lines.push(view.list(["Service", "Status", "Local URL"], &list));
    }
    if verbose {
        for ep in endpoints.iter().filter(|e| e["route"] != "published") {
            lines.push(format!("  {}  {}", field(ep, "service"), field(ep, "url")));
        }
    }
    lines.join("\n")
}

fn notices(view: View, w: &Value, verbose: bool) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(outcome) = w["teardown"].as_str() {
        lines.push(format!(
            "  Teardown {}. Inspect the log and any external effects.",
            safe(outcome)
        ));
    }
    if let Some(detail) = w["teardown_error"].as_str()
        && w["reason"] != detail
    {
        lines.push(format!("  {}", view.warn(&safe(detail))));
    }
    for key in ["reason", "warning"] {
        if let Some(message) = w[key].as_str().filter(|s| !s.is_empty()) {
            lines.push(format!("  {}", view.warn(&safe(message))));
        }
    }
    for item in rows(w, "waiting").iter().filter_map(Value::as_str) {
        lines.push(format!("  {}", safe(item)));
    }
    if let Some(checkout) = w["checkout_state"].as_str().filter(|s| *s != "verified") {
        lines.push(format!("  Checkout {}", safe(checkout)));
    }
    // Always keep recovery advice, including run guards. A routine stop
    // command for *every* healthy workspace belongs in the verbose view.
    let action =
        verbose || !lines.is_empty() || !matches!(w["state"].as_str(), Some("ready" | "stopped"));
    if !rows(w, "shares").is_empty() {
        lines.push(format!("\n{}", view.title("Sharing")));
        for grant in rows(w, "shares") {
            lines.extend(super::access::grant(view, w, grant));
        }
    }
    if action && let Some(next) = w["next"].as_str().filter(|s| !s.is_empty()) {
        lines.push(format!("  {}", view.accent(&safe(next))));
    }
    lines
}

pub(super) fn result(view: View, value: &Value, verbose: bool, receipt: Option<&str>) -> String {
    let mut report = summary(view, value, verbose);
    // A partial report can contain an empty list of shares even if other
    // grants are live. Acknowledge only the scope of the requested withdrawal.
    if let Some(message) = receipt
        && value["state"] != "uncertain"
        && value["active"] == true
    {
        report.push('\n');
        report.push_str(&view.good(message));
    }
    report
}

pub(super) fn summary(view: View, value: &Value, verbose: bool) -> String {
    let Some(items) = value.as_array() else {
        let mut lines = vec![single(view, value, verbose)];
        lines.extend(notices(view, value, verbose));
        return lines.join("\n");
    };
    if items.is_empty() {
        return format!(
            "No registered workspaces.\nReview a checkout with {}, then run {}.",
            view.accent("parcela init"),
            view.accent("parcela up")
        );
    }
    // Two repositories can have the same checkout name. Keep each card, its
    // path and its notices together when names alone would be ambiguous.
    let mut names = HashSet::new();
    if verbose || items.iter().any(|w| !names.insert(w["name"].as_str())) {
        return items
            .iter()
            .map(|w| summary(view, w, verbose))
            .collect::<Vec<_>>()
            .join("\n\n");
    }
    let mut sections = vec![overview(view, items)];
    for w in items {
        let details = notices(view, w, false);
        if !details.is_empty() {
            sections.push(format!(
                "{}\n{}",
                view.title(&field(w, "name")),
                details.join("\n")
            ));
        }
    }
    sections.push(format!(
        "{} for full paths, IDs and commands.",
        view.accent("parcela status -v")
    ));
    sections.join("\n\n")
}

pub(super) fn worktrees(view: View, value: &Value, verbose: bool) -> String {
    let items = rows(value, "worktrees");
    let mut lines = Vec::new();
    if let Some(warning) = value["warning"].as_str() {
        lines.push(view.warn(&safe(warning)));
    }
    if items.is_empty() {
        lines.push("No checkouts found.".into());
        return lines.join("\n");
    }
    let mut list = Vec::new();
    let mut actions = Vec::new();
    for item in items {
        let name = item["git"]
            .as_object()
            .and_then(|_| crate::project::discovery::git_label(item))
            .or_else(|| item["jj_workspace"].as_str().map(str::to_owned))
            .or_else(|| item["name"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "—".into());
        let raw = item["state"].as_str().unwrap_or("unknown");
        let mut status = state(view, raw);
        if item["active"] == true {
            status.push_str(" · active");
        }
        let path = directory(item, verbose);
        if verbose || !matches!(raw, "registered" | "unregistered" | "unconfigured") {
            let mut entries = vec![view.title(&path)];
            if let Some(id) = item["workspace"].as_str() {
                entries.push(format!("  Workspace ID  {}", safe(id)));
            }
            if let Some(run) = item["run"].as_str() {
                entries.push(format!("  Run ID        {}", safe(run)));
            }
            if let Some(original) = item["registered_path"].as_str()
                && item["path"] != original
            {
                entries.push(format!("  Registered    {}", safe(original)));
            }
            if let Some(next) = item["next"].as_str() {
                entries.push(format!("  {}", view.accent(&safe(next))));
            }
            actions.push(entries.join("\n"));
        }
        list.push([safe(&name), status, path]);
    }
    lines.push(view.list(["Checkout", "Status", "Directory"], &list));
    if !verbose {
        actions.push(format!(
            "{} for IDs and next steps.",
            view.accent("parcela status --worktrees -v")
        ));
    }
    lines.extend(actions);
    lines.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const URL: &str = "https://demo-shop-34dfbgmcpt.localhost:1443";
    const STOP: &str = "parcela -w ws-id down --if-run current-id";

    fn example() -> Value {
        json!({"name":"demo","workspace":"ws-id","run":"current-id","active":true,
            "path":"/code/demo","state":"ready","ready":true,"next":STOP,
            "services":[{"name":"setup","status":"completed"},{"name":"css","status":"running"},{"name":"web","status":"running"}],
            "endpoints":[{"service":"web","route":"published","url":URL}]})
    }

    #[test]
    fn the_default_overview_saves_the_run_guard_for_verbose_output() {
        for width in [40, 80, 120] {
            for color in [false, true] {
                let view = View { width, color };
                let example = example();
                let items = json!([example]);
                let compact = summary(view, &items, false);
                assert!(compact.contains(URL) && compact.contains("Ready"));
                assert_eq!(compact.contains("Local URL"), width >= 80);
                assert_eq!(compact.contains('\x1b'), color);
                assert!(!compact.contains("ws-id") && !compact.contains("/code/demo"));
                let single = summary(view, &example, false);
                assert!(
                    single.contains("css") && single.contains("web") && !single.contains("setup")
                );
                let full = summary(view, &items, true);
                assert!(
                    full.contains(STOP) && full.contains("/code/demo") && full.contains("setup")
                );
            }
        }
    }

    #[test]
    fn duplicate_names_show_paths_and_failed_routes_never_appear_live() {
        let view = View {
            width: 110,
            color: false,
        };
        let mut other = example();
        other["path"] = json!("/archive/demo");
        other["state"] = json!("unavailable");
        other["reason"] = json!("service_unhealthy");
        other["endpoints"][0]["route"] = json!("owner_unavailable");
        other["next"] = json!("parcela -w other-id logs web");
        let text = summary(view, &json!([example(), other]), false);
        assert!(text.contains("/code/demo") && text.contains("/archive/demo"));
        assert!(
            text.contains("service_unhealthy") && text.contains("parcela -w other-id logs web")
        );
        assert_eq!(text.matches(URL).count(), 1);
    }

    #[test]
    fn a_partial_report_cannot_confirm_the_absence_of_other_grants() {
        let view = View {
            width: 100,
            color: false,
        };
        let uncertain = json!({"state":"uncertain","shares":[],"active":true});
        let receipt = Some("Withdrew grant A.");
        let output = result(view, &uncertain, false, receipt);
        assert!(
            output.contains("Uncertain")
                && !output.contains("Withdrew")
                && !output.contains("No active shares")
        );
        let confirmed =
            json!({"state":"ready","active":true,"shares":[{"service":"web","state":"published"}]});
        let output = result(view, &confirmed, false, receipt);
        assert!(output.contains("Withdrew grant A.") && output.contains("published"));
    }

    #[test]
    fn stopped_runs_do_not_offer_a_live_url_or_running_workers() {
        let view = View {
            width: 100,
            color: false,
        };
        let mut stopped = example();
        stopped["state"] = json!("stopped");
        stopped["ready"] = json!(false);
        stopped["active"] = json!(false);
        stopped["endpoints"][0]["route"] = json!("stopped");
        stopped["next"] = json!("parcela -w ws-id up");
        let text = summary(view, &stopped, false);
        assert!(text.contains("Stopped") && !text.contains(URL) && !text.contains("Running"));
        let text = summary(view, &stopped, true);
        assert!(
            text.contains("Last run ID")
                && text.contains("parcela -w ws-id up")
                && !text.contains(" down ")
        );
    }
}
