//! Show the commands and probes from the same document that confirmation
//! rechecks. Only variable names leave the agent. Private overrides are
//! reviewed separately when the agent issues a one-use approval.
use crate::machine::{
    account::catalog::Item,
    data,
    policy::{Account, digest},
};
use crate::project::config::Manifest;
use anyhow::Result;
use serde_json::{Value, json};

pub(super) fn review(account: &Account, item: &Item) -> Result<Value> {
    let checkout = &item.checkout;
    let (document, manifest) = checkout.confirmed(None)?;
    let mut plan = commands(&manifest);
    plan["digest"] = json!(digest(document.as_bytes()));
    plan["workspace"] = json!(checkout.id);
    plan["revision"] = json!(item.revision);
    plan["source"] = json!(checkout.source);
    plan["project"] = json!(checkout.project_id);
    plan["data"] = json!(data::preview(account, &checkout.resource(), &manifest)?);
    Ok(plan)
}

fn commands(manifest: &Manifest) -> Value {
    let mut services = Vec::new();
    for (name, process) in &manifest.processes {
        if let Some(compose) = &process.compose {
            services.push(json!({
                "name": name,
                "role": "compose",
                "command": format!("Review {} and run parcela up in your terminal. Private Compose dependencies have no host ports.", compose.file),
                "stop": "Stop recorded containers by ID. Retain volumes.",
                "depends_on": [],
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
        "ports": manifest.ports,
        "declared": manifest.data,
        "compose_file": manifest.compose().map(|c| &c.file),
    })
}

#[test]
fn review_includes_declared_readiness_and_names_only() -> Result<()> {
    let document = r#"version: 1
project: demo
readiness_timeout_seconds: 75
env: {SESSION_KEY: project-secret}
ports: [cache]
services:
  web:
    command: bin/web
    working_dir: web
    http: {healthcheck: /ready}
    env: {ASSET_HOST: service-secret}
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
    let plan = commands(&Manifest::parse(document)?);
    assert_eq!(plan["default_service"], "web");
    assert_eq!(plan["readiness_timeout_seconds"], 75);
    assert_eq!(plan["environment_names"], json!(["SESSION_KEY"]));
    assert_eq!(plan["ports"], json!(["cache"]));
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
