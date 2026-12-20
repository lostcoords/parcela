use super::{View, safe};
use serde_json::Value;

pub(super) fn init(view: View, value: &Value) -> String {
    // A setup prompt is intended to be copied exactly, as is the YAML itself.
    if let Some(prompt) = value.as_str() {
        return prompt.to_owned();
    }
    if value["plan"].is_object() {
        return summary(view, value);
    }
    let yaml = value["yaml"].as_str().unwrap_or("").trim_end_matches('\n');
    let next = literal(&value["next"]);
    let action = if value["written"] == true {
        view.good(&format!("Saved {}", literal(&value["path"])))
    } else {
        view.title("Preview only. No files written.")
    };
    format!("{yaml}\n\n{action}\n{next}")
}

pub(super) fn created(view: View, value: &Value) -> String {
    format!(
        "{}\n{}\n\n{}",
        view.good("Checkout created"),
        view.fields(&[
            ("Directory", literal(&value["path"])),
            ("Workspace ID", literal(&value["workspace"])),
        ]),
        literal(&value["next"])
    )
}

pub(super) fn reconnected(view: View, value: &Value) -> String {
    format!(
        "{}\n{}\n\n{}",
        view.good(&format!("Reconnected {}", literal(&value["name"]))),
        view.fields(&[
            ("Previous", literal(&value["previous_path"])),
            ("Directory", literal(&value["path"])),
            ("Workspace ID", literal(&value["workspace"])),
        ]),
        view.accent(&literal(&value["next"]))
    )
}

pub(super) fn logs(view: View, value: &Value, terminal: bool) -> String {
    let mut text = String::new();
    let services = value.as_object().into_iter().flatten();
    let width = services
        .clone()
        .map(|(key, _)| super::view::columns(&safe(key)))
        .max()
        .unwrap_or(0);
    for (index, (service, lines)) in services.enumerate() {
        let label = if terminal {
            crate::paint::Paint { color: view.color }.log_prefix(index, &safe(service), width)
        } else {
            format!("{service} ")
        };
        for line in lines
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            text.push_str(&label);
            text.push(' ');
            if terminal {
                text.push_str(&safe(line))
            } else {
                text.push_str(line)
            }
            text.push('\n');
        }
    }
    if terminal && text.is_empty() {
        return view.dim("No log entries yet.");
    }
    text
}

/// Escape terminal controls, preserving shell quotes in a one-line review.
fn literal(value: &Value) -> String {
    let mut out = String::new();
    for ch in value.as_str().unwrap_or_default().chars() {
        match ch {
            '\'' | '"' => out.push(ch),
            _ => out.extend(ch.escape_debug()),
        }
    }
    out
}

fn names(lines: &mut Vec<String>, label: &str, value: &Value) {
    if let Some(list) = value.as_array().filter(|list| !list.is_empty()) {
        let names = list.iter().map(literal).collect::<Vec<_>>().join(", ");
        lines.push(format!("  {label}  {names}"));
    }
}

pub(super) fn summary(view: View, review: &Value) -> String {
    let plan = &review["plan"];
    let mut lines = vec![
        format!(
            "{}  {}",
            view.title(&literal(&review["project"])),
            view.dim(&literal(&review["path"]))
        ),
        "Declared commands only. No private inputs read or commands run.".into(),
        format!(
            "Readiness limit  {}s excluding hooks",
            plan["readiness_timeout_seconds"]
        ),
    ];
    names(&mut lines, "Project variables", &plan["environment_names"]);
    names(
        &mut lines,
        "Referenced variables",
        &plan["environment_references"],
    );
    names(&mut lines, "Named ports", &plan["ports"]);
    for item in plan["services"].as_array().into_iter().flatten() {
        let role = match item["role"].as_str() {
            Some("http") if item["name"] == plan["default_service"] => "HTTP · default",
            Some("http") => "HTTP",
            Some("compose") => "Compose",
            _ => "worker",
        };
        lines.push(format!(
            "\n{} · {}",
            view.title(&literal(&item["name"])),
            view.dim(role)
        ));
        if item["role"] == "compose" {
            lines.push(format!(
                "  Review {} before starting",
                literal(&item["file"])
            ));
            names(&mut lines, "Private services", &item["compose_services"]);
            lines.push(
                "  Set DOCKER_HOST in the private environment file for a trusted Linux engine."
                    .into(),
            );
        } else {
            lines.push(format!("  {}", literal(&item["command"])));
        }
        if item["working_dir"].is_string() {
            lines.push(format!("  Directory  {}", literal(&item["working_dir"])));
        }
        names(&mut lines, "Requires", &item["depends_on"]);
        names(&mut lines, "Variables", &item["environment_names"]);
        if item["readiness_path"].is_string() {
            lines.push(format!(
                "  Ready when GET {} returns 2xx",
                literal(&item["readiness_path"])
            ));
        } else if item["healthcheck"].is_string() {
            lines.push(format!(
                "  Ready on exit 0  {}",
                literal(&item["healthcheck"])
            ));
        } else if item["role"] == "worker" {
            lines.push("  Ready when the process starts".into());
        }
        if item["stop"].is_string() {
            lines.push(format!("  Stop  {}", literal(&item["stop"])));
        }
    }
    for item in plan["hooks"].as_array().into_iter().flatten() {
        let when = if item["name"] == "setup" {
            "once for fresh data"
        } else {
            "each start"
        };
        lines.push(format!(
            "\n{}  {when}\n  {}",
            view.title(&literal(&item["name"])),
            literal(&item["command"])
        ));
        names(&mut lines, "Requires", &item["depends_on"]);
    }
    if review["teardown"].is_string() {
        let when = if plan["compose_file"].is_string() {
            "unavailable with Compose"
        } else {
            "only on separate approval after stopping"
        };
        lines.push(format!(
            "\nteardown · {when}\n  {}",
            literal(&review["teardown"])
        ));
    }
    lines.push(format!(
        "\n{}",
        view.title("Snapshot paths under $PARCELA_DATA_DIR")
    ));
    let before = lines.len();
    names(&mut lines, "Files", &plan["declared"]["files"]);
    names(&mut lines, "SQLite", &plan["declared"]["sqlite"]);
    if lines.len() == before {
        lines.push("  None declared".into());
    }
    lines.push(format!("\n{}", literal(&review["next"])));
    lines.join("\n")
}

#[test]
fn private_dependencies_show_services_and_required_owner_input() -> anyhow::Result<()> {
    let document = "version: 1
project: example
services:
  app: {command: bin/run, depends_on: [storage]}
  storage: {compose: {file: stack.yml, services: [db, cache]}}
";
    let result = crate::project::config::Manifest::parse_native(document);
    if !cfg!(target_os = "linux") {
        assert!(result.unwrap_err().to_string().contains("Linux"));
        return Ok(());
    }
    let plan = crate::machine::checkout::plan::commands(&result?);
    assert_eq!(
        plan["services"][1]["compose_services"],
        serde_json::json!(["db", "cache"])
    );
    assert!(plan["services"][1].get("command").is_none());
    let text = summary(
        View {
            color: false,
            width: 80,
        },
        &serde_json::json!({"project":"example","plan":plan,"teardown":"bin/clean"}),
    );
    for expected in [
        "DOCKER_HOST",
        "db, cache",
        "stack.yml",
        "unavailable with Compose",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert!(!text.contains("docker compose"));
    Ok(())
}
