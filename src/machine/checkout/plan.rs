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
