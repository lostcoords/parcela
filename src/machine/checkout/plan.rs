//! Commands the project declares, shared by offline review and the dashboard.
//! No private inputs or machine state are needed to construct this view.
use crate::project::config::Manifest;
use serde_json::{Value, json};

pub(in crate::machine) fn commands(manifest: &Manifest) -> Value {
    let references: std::collections::BTreeSet<_> = manifest
        .environment
        .values()
        .chain(
            manifest
                .processes
                .values()
                .flat_map(|service| service.env.values()),
        )
        .flat_map(|value| crate::environment::variables::referenced_names(value))
        .collect();
    let mut services = Vec::new();
    for (name, process) in &manifest.processes {
        if let Some(compose) = &process.compose {
            services.push(json!({
                "name": name,
                "role": "compose",
                "file": compose.file,
                "compose_services": compose.services,
                "stop": "Stop recorded containers by ID. Retain volumes.",
                "depends_on": process.depends_on,
            }));
            continue;
        }
        let http = manifest.services.get(name);
        services.push(json!({
            "name": name,
            "role": if http.is_some() { "http" } else { "worker" },
            "readiness_path": http.map(|service| &service.readiness_path),
            "healthcheck": process.healthcheck,
            "command": process.command,
            "working_dir": process.working_dir,
            "environment_names": process.env.keys().collect::<Vec<_>>(),
            "depends_on": process.depends_on,
            "stop": process.stop,
        }));
    }
    let hooks: Vec<_> = manifest
        .hooks
        .iter()
        .map(|(name, hook)| {
            json!({
                "name": name,
                "command": hook.command,
                "depends_on": hook.depends_on,
            })
        })
        .collect();
    json!({
        "services": services,
        "default_service": manifest.default_service,
        "readiness_timeout_seconds": manifest.readiness_timeout_seconds,
        "environment_names": manifest.environment.keys().collect::<Vec<_>>(),
        "hooks": hooks,
        "environment_references": references,
        "ports": manifest.ports,
        "declared": manifest.data,
        "compose_file": manifest.compose().map(|c| &c.file),
    })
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

pub(in crate::machine) fn summary(review: &Value) -> String {
    let plan = &review["plan"];
    let mut lines = vec![
        format!(
            "{}  {}",
            literal(&review["project"]),
            literal(&review["path"])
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
        lines.push(format!("\n{} · {role}", literal(&item["name"])));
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
            "\n{} · {when}\n  {}",
            literal(&item["name"]),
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
    lines.push("\nSnapshot paths under $PARCELA_DATA_DIR".into());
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
fn review_includes_declared_readiness_and_names_only() -> anyhow::Result<()> {
    let document = r#"version: 1
project: demo
readiness_timeout_seconds: 75
env: {SESSION_KEY: 'project-secret-${SESSION}-${SESSION}'}
ports: [cache]
services:
  web:
    command: bin/web
    working_dir: web
    http: {healthcheck: /ready}
    env: {ASSET_HOST: 'service-secret-${ASSETS}-${NOT A NAME}'}
    depends_on: [api]
    stop: bin/stop
  api:
    command: bin/api
    http: {subdomain: api, healthcheck: '/api/health?check=db'}
  worker:
    command: bin/jobs
    healthcheck: bin/check-jobs
hooks:
  setup: {command: bin/setup, depends_on: [worker]}
  prestart: {command: bin/migrate, depends_on: [worker]}
"#;
    let plan = commands(&Manifest::parse_native(document)?);
    assert_eq!(plan["default_service"], "web");
    assert_eq!(plan["readiness_timeout_seconds"], 75);
    assert_eq!(plan["environment_names"], json!(["SESSION_KEY"]));
    assert_eq!(plan["ports"], json!(["cache"]));
    assert_eq!(plan["environment_references"], json!(["ASSETS", "SESSION"]));
    let services = &plan["services"];
    assert_eq!(services[0]["name"], "api");
    assert_eq!(services[0]["role"], "http");
    assert_eq!(services[0]["readiness_path"], "/api/health?check=db");
    assert_eq!(services[1]["name"], "web");
    assert_eq!(services[1]["role"], "http");
    assert_eq!(services[1]["readiness_path"], "/ready");
    assert_eq!(services[1]["environment_names"], json!(["ASSET_HOST"]));
    assert_eq!(services[1]["depends_on"], json!(["api"]));
    assert_eq!(services[1]["working_dir"], "web");
    assert_eq!(services[1]["stop"], "bin/stop");
    assert_eq!(services[2]["role"], "worker");
    assert_eq!(services[2]["healthcheck"], "bin/check-jobs");
    assert!(services[2]["readiness_path"].is_null());
    assert_eq!(
        plan["hooks"],
        json!([
            {"name":"setup", "command":"bin/setup", "depends_on":["worker"]},
            {"name":"prestart", "command":"bin/migrate", "depends_on":["worker"]}
        ])
    );
    assert!(!plan.to_string().contains("-secret"));
    Ok(())
}

#[test]
fn private_dependencies_show_services_and_required_owner_input() -> anyhow::Result<()> {
    let document = "version: 1
project: example
services:
  app: {command: bin/run, depends_on: [storage]}
  storage: {compose: {file: stack.yml, services: [db, cache]}}
";
    let result = Manifest::parse_native(document);
    if !cfg!(target_os = "linux") {
        assert!(result.unwrap_err().to_string().contains("Linux"));
        return Ok(());
    }
    let plan = commands(&result?);
    assert_eq!(
        plan["services"][1]["compose_services"],
        json!(["db", "cache"])
    );
    assert!(plan["services"][1].get("command").is_none());
    let text = summary(&json!({"project":"example","plan":plan,"teardown":"bin/clean"}));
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
