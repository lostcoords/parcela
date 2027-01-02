//! Exercise the same agent responses used by status with and without a selector.
//! The saved launches and reports never bind a socket or run a project command.
use super::*;
use crate::machine::edge::{
    protocol::Shared,
    store::{Allocation, Name},
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
};

async fn samples() -> Result<Value> {
    let home = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let state = home.path().canonicalize()?;
    let mut machine = policy::tests::fixture();
    machine.accounts[0].fixture_state = Some(state.clone());
    machine.local.port = 32443;
    let mut agent = Agent::new(machine.accounts[0].clone(), machine);
    let account = &agent.account;
    let document = "version: 1\nproject: demo\nservices:\n  worker: {command: PRIVATE_COMMAND}\n";
    fs::write(state.join("parcela.yaml"), document)?;
    let workspace = register(account, &state, None)?;
    let root = catalog::runtime(account, workspace);
    let db = Catalog::open(account, true)?;
    let stopped = agent.view(&db.get(workspace)?).await?;
    // Point a different enrollment at this catalog. No row may be visible.
    let mut foreign = policy::tests::fixture();
    foreign.accounts[0].fixture_state = Some(state.clone());
    foreign.accounts[0].alias = "bob".into();
    assert!(
        Agent::new(foreign.accounts[0].clone(), foreign)
            .list()
            .await
            .is_err()
    );
    let run = Uuid::new_v4();
    db.intent(workspace, run)?;
    let pending = agent.view(&db.get(workspace)?).await?;
    let mut launch = Launch {
        checkout: db.get(workspace)?.checkout,
        allocation: Allocation {
            workspace,
            run,
            generation: 1,
            endpoints: BTreeMap::new(),
            ports: BTreeMap::new(),
        },
        local_port: 32443,
        lan_port: None,
        default_service: None,
        lan_candidate: false,
        tailnet_candidates: BTreeMap::new(),
        document: document.into(),
        inputs: None,
        compose_digest: None,
        teardown: None,
        boot: process::boot_id()?,
    };
    launch.save(account)?;
    let lock = Lock::acquire(&root.join("owner.lock"))?;
    let mut owner = Report::starting(run, &lock)?;
    owner.phase = Phase::Ready;
    owner.reached_ready = true;
    db.activate(workspace, run, &launch.boot, false)?;
    owner.save(&root, None)?;
    let ready = agent.view(&db.get(workspace)?).await?;
    db.release(workspace, run)?;

    // The new run has an HTTP endpoint. An older run's grant must never
    // surface even if the edge's most recent observation still includes it.
    let next = Uuid::new_v4();
    db.intent(workspace, next)?;
    launch.allocation.run = next;
    launch.allocation.generation = 2;
    launch.allocation.endpoints.insert(
        "web".into(),
        (
            Name {
                binding: Uuid::new_v4(),
                hostname: "demo-abcdefghij.localhost".into(),
            },
            31001,
        ),
    );
    launch.document = "version: 1
project: demo
services:
  api: {command: PRIVATE_API, http: {subdomain: api, healthcheck: /}}
  web: {command: PRIVATE_WEB, http: {healthcheck: /}}
"
    .into();
    launch.allocation.endpoints.insert(
        "api".into(),
        (
            Name {
                binding: Uuid::new_v4(),
                hostname: "api-demo-abcdefghij.localhost".into(),
            },
            31002,
        ),
    );
    launch.default_service =
        crate::project::config::Manifest::parse(&launch.document)?.default_service;
    launch.lan_candidate = true;
    launch.save(account)?;
    let grant = Shared {
        id: Uuid::new_v4(),
        run: next,
        generation: 2,
        service: "web".into(),
        audience: Audience::Lan,
        url: "https://demo-abcdefghij.local:32443".into(),
        state: "announcing".into(),
        expires_at: Some(1800000000),
        short_url: None,
        certificate: None,
    };
    agent.routes.write().unwrap().shares = vec![
        Shared {
            run,
            generation: 1,
            url: "https://PRIVATE_GRANT.local".into(),
            ..grant.clone()
        },
        grant,
    ];
    db.activate(workspace, next, &launch.boot, false)?;
    owner.run = next;
    owner.save(&root, None)?;
    // Edits to the checkout cannot swap the main URL of this run.
    let edited = "version: 1
project: demo
services:
  web: {command: PRIVATE_WEB, http: {subdomain: web, healthcheck: /}}
  api: {command: PRIVATE_API, http: {healthcheck: /}}
";
    assert_eq!(
        crate::project::config::Manifest::parse(edited)?
            .default_service
            .as_deref(),
        Some("api")
    );
    fs::write(state.join("parcela.yaml"), edited)?;
    let unpublished = agent.view(&db.get(workspace)?).await?;
    assert_eq!(unpublished["endpoints"][0]["service"], "web");
    assert_eq!(unpublished["endpoints"][1]["service"], "api");
    let mut report = serde_json::to_value(owner)?;
    report["processes"] = json!({"services": [
        {"name":"worker","status":"exited","pid":null,"restartable":true,"exit_code":7}
    ]});
    let mut owner: Report = serde_json::from_value(report)?;
    owner.phase = Phase::Degraded;
    owner.save(&root, None)?;
    let list = agent.list().await?;
    owner.phase = Phase::Stopped;
    owner.save(&root, None)?;
    let closing = agent.view(&db.get(workspace)?).await?;
    db.release(workspace, next)?;
    // A port change applies to reserved origins without rewriting the launch.
    let saved = fs::read(root.join("run.json"))?;
    for (port, suffix) in [(443, ""), (1443, ":1443")] {
        agent.port = port;
        let current = agent.view(&db.get(workspace)?).await?;
        let ep = &current["endpoints"][0];
        assert_eq!(ep["route"], "stopped");
        assert_eq!(
            ep["url"],
            format!("https://demo-abcdefghij.localhost{suffix}")
        );
        assert_eq!(fs::read(root.join("run.json"))?, saved);
    }
    let history = agent.view(&db.get(workspace)?).await?;
    private::write_json(&root.join("owner.json"), &json!({"PRIVATE_FIELD": true}))?;
    let uncertain = agent.view(&db.get(workspace)?).await?;
    Ok(json!({ "stopped":stopped, "pending":pending, "ready":ready,
        "unpublished":unpublished, "list":list, "closing":closing,
        "history":history, "uncertain":uncertain }))
}

#[tokio::test]
async fn native_status_v1_fields() -> Result<()> {
    let schema: Value = serde_json::from_str(include_str!("../../../specs/schema/status-v1.json"))?;
    let rows = samples().await?;
    assert!(!rows.to_string().contains("PRIVATE_"));
    assert_eq!(rows["pending"]["reason"], "preparation_pending");
    assert_eq!(rows["ready"]["ready"], true);
    assert_eq!(rows["unpublished"]["application_ready"], true);
    assert_eq!(rows["unpublished"]["ready"], false);
    let row = &rows["list"][0];
    assert_eq!(row["state"], "unavailable");
    assert_eq!(row["shares"].as_array().unwrap().len(), 1);
    assert_eq!(row["shares"][0]["run"], row["run"]);
    assert_eq!(row["shares"][0]["generation"], row["generation"]);
    assert_eq!(rows["closing"]["release_pending"], true);
    assert_eq!(rows["history"]["run"], rows["closing"]["run"]);
    assert_eq!(rows["uncertain"]["state"], "uncertain");

    let required = |name: &str, value: &Value| {
        for field in schema["definitions"][name]["required"].as_array().unwrap() {
            let field = field.as_str().unwrap();
            assert!(value.get(field).is_some(), "missing {field} in {value}");
        }
    };
    for sample in rows.as_object().unwrap().values() {
        let row = if let Some(list) = sample.as_array() {
            assert_eq!(list.len(), 1);
            &list[0]
        } else {
            sample
        };
        assert_eq!(row["schema"], 1);
        assert_eq!(row["workspace"], rows["stopped"]["workspace"]);
        assert_eq!(row["account"], "alice");
        required("workspace", row);
        for (name, section) in [
            ("service", "services"),
            ("endpoint", "endpoints"),
            ("share", "shares"),
        ] {
            if let Some(items) = row[section].as_array() {
                for item in items {
                    required(name, item);
                }
            }
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Python fastjsonschema for full Draft 7 validation"]
async fn native_status_v1_schema() -> Result<()> {
    let rows = samples().await?;
    let mut check = Command::new("python3")
        .arg("tests/native_status_schema.py")
        .stdin(Stdio::piped())
        .spawn()?;
    serde_json::to_writer(check.stdin.take().unwrap(), &rows)?;
    assert!(check.wait()?.success());
    Ok(())
}
