use super::*;
#[cfg(target_os = "linux")]
use crate::state::{private, registry::Role};

fn binding() -> Binding {
    Binding {
        context: Engine::Machine,
        daemon: "local".into(),
        project: "parcela-123".into(),
        enrollment: Uuid::new_v4(),
        resource: Uuid::new_v4(),
        claim: Uuid::new_v4(),
        services: BTreeSet::from(["web".into()]),
        networks: BTreeSet::new(),
        volumes: BTreeSet::from(["db".into()]),
        observed: None,
        program: None,
        cleanup_started: false,
    }
}

#[test]
fn labels_alone_never_authorize_replacement_objects() -> Result<()> {
    let mut assignment = binding();
    let mut labels = assignment.overlay()["services"]["web"]["labels"].clone();
    labels["com.docker.compose.project"] = json!(assignment.project);
    labels["com.docker.compose.service"] = json!("web");
    assert_eq!(assignment.key(&labels, "service")?, "web");
    for key in [
        "run.parcela.resource",
        "run.parcela.claim",
        "run.parcela.enrollment",
        "com.docker.compose.project",
    ] {
        let mut altered = labels.clone();
        altered[key] = json!("unrelated");
        assert!(assignment.key(&altered, "service").is_err());
    }
    let mut scope = Cleanup::default();
    assert!(assignment.verify(&scope).is_err());
    scope.containers.insert("web".into(), "first".into());
    scope
        .retained_volumes
        .insert("db".into(), "original".into());
    assignment.observed = Some(scope.clone());
    assignment.verify(&scope)?;
    scope.containers.insert("web".into(), "second".into());
    assert!(assignment.verify(&scope).is_err());
    scope.containers.clear();
    assert!(assignment.verify(&scope).is_err());
    assignment.cleanup_started = true;
    assignment.verify(&scope)?;
    scope.containers.insert("web".into(), "second".into());
    assert!(assignment.verify(&scope).is_err());
    scope.containers.clear();
    scope.retained_volumes.clear();
    assert!(assignment.verify(&scope).is_err());
    Ok(())
}

#[test]
fn stopped_services_cannot_own_unverified_networks_or_ports() {
    let assignment = binding();
    let networks = BTreeMap::from([("internal".into(), "first".into())]);
    let mut container = json!({
        "HostConfig":{"NetworkMode":"parcela-123_internal","PublishAllPorts":false},
        "NetworkSettings":{"Networks":{"parcela-123_internal":{"NetworkID":"first"}}}
    });
    assert!(assignment.private_network(&container, &networks));
    for mode in ["host", "default", "container:foreign", "none"] {
        let mut changed = container.clone();
        changed["HostConfig"]["NetworkMode"] = json!(mode);
        assert!(!assignment.private_network(&changed, &networks));
    }
    let mut published = container.clone();
    published["HostConfig"]["PortBindings"] = json!({"80/tcp":[{"HostPort":"8080"}]});
    assert!(!assignment.private_network(&published, &networks));
    container["NetworkSettings"]["Networks"]["parcela-123_internal"]["NetworkID"] =
        json!("changed");
    assert!(!assignment.private_network(&container, &networks));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a networkless guest created by scripts/check-compose-vm"]
fn isolated_engine() -> Result<()> {
    ensure!(
        std::env::current_exe()? == std::path::Path::new("/fixture")
            && fs::read_to_string("/proc/cmdline")?
                .split_whitespace()
                .any(|arg| arg == "parcelavm"),
        "only run in the disposable Compose guest"
    );
    let phase = std::env::var("PARCELA_COMPOSE_PHASE")?;
    let inv = Inventory {
        enrollment: Uuid::from_u128(1),
        home: "/home/alice".into(),
        state: "/home/alice/state".into(),
    };
    private::directory(&inv.state)?;
    let mut manifest = Manifest::parse(
        "version: 1\nproject: shop\nservices:\n  deps:\n    compose:\n      file: compose.yaml\n      services: [web, worker]\n",
    )?;
    let compose = manifest
        .processes
        .get_mut("deps")
        .unwrap()
        .compose
        .as_mut()
        .unwrap();
    compose.started = compose.services.clone();
    compose.volumes = vec!["items".into()];
    let workspace = |n: u128| -> Result<Workspace> {
        let source = inv.home.join(format!("checkout-{n}"));
        private::directory(&source)?;
        Workspace::fixture(crate::state::registry::Workspace {
            id: Uuid::from_u128(n).to_string(),
            project_id: manifest.project.id.clone(),
            source,
            label: "identical-label".into(),
            role: Role::Preview,
            hostname: "shop.example".into(),
            generation: 1,
            vcs: "none".into(),
        })
    };
    let a = workspace(2)?;
    let b = workspace(3)?;
    let docker = |args: &[&str]| -> Result<()> {
        let status = Command::new("/usr/bin/docker")
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin")
            .env("HOME", "/home/alice")
            .args(["--host", "unix:///run/docker.sock"])
            .args(args)
            .status()?;
        ensure!(status.success(), "guest Docker fixture failed");
        Ok(())
    };
    let create = |ws: &Workspace| -> Result<Cleanup> {
        let id = Uuid::parse_str(&ws.context.id)?;
        private::directory(&inv.runtime(id))?;
        inv.clone().begin(ws, &manifest)?;
        let assignment = inv.bind(ws, &manifest, Engine::Machine)?;
        let file = ws.context.source.join("compose.yaml");
        let overlay = ws.context.source.join("ownership.json");
        let service = json!({"image":"parcela-fixture:offline","command":["never-start"],"network_mode":"none","volumes":["items:/data"]});
        private::write_json(
            &file,
            &json!({"services":{"web":service,"worker":service},"volumes":{"items":{}}}),
        )?;
        private::write_json(&overlay, &assignment.overlay())?;
        docker(&[
            "compose",
            "--project-name",
            &assignment.project,
            "-f",
            file.to_str().unwrap(),
            "-f",
            overlay.to_str().unwrap(),
            "create",
            "--pull",
            "never",
            "--no-build",
        ])?;
        inv.inspect_stopped(ws, &manifest, Inspection::Record)
    };
    match phase.as_str() {
        "create" => {
            let first = create(&a)?;
            let second = create(&b)?;
            assert_ne!(first.containers, second.containers);
            assert_ne!(first.retained_volumes, second.retained_volumes);
            assert_eq!(first.containers.len(), 2);
            assert_eq!(first.retained_volumes.len(), 1);
            assert_eq!(
                inv.inspect_stopped(&a, &manifest, Inspection::Preview)?,
                first
            );
            let mut stale = first.clone();
            stale.containers.remove("worker");
            assert!(
                inv.inspect_stopped(&a, &manifest, Inspection::BeginCleanup(&stale))
                    .is_err()
            );
            inv.inspect_stopped(&a, &manifest, Inspection::BeginCleanup(&first))?;
            assert!(inv.inspect(&a, &manifest)?.allow_start().is_err());
            // Simulate a lost reply after one independently reviewed deletion.
            docker(&["container", "rm", "--", &first.containers["worker"]])?;
            let remaining = inv.inspect_stopped(&a, &manifest, Inspection::Preview)?;
            assert_eq!(remaining.containers.len(), 1);
            assert_eq!(remaining.retained_volumes, first.retained_volumes);
            assert_eq!(
                inv.inspect_stopped(&b, &manifest, Inspection::Preview)?,
                second
            );
            let record = inv.get(Uuid::from_u128(2))?.unwrap();
            assert!(Binding::reserve(&record, &manifest, Engine::Machine).is_err());
            let other = workspace(4)?;
            private::directory(&inv.runtime(Uuid::from_u128(4)))?;
            inv.clone().begin(&other, &manifest)?;
            let project = inv.get(Uuid::from_u128(4))?.unwrap().compose_project();
            docker(&["volume", "create", &format!("{project}_items")])?;
            assert!(inv.bind(&other, &manifest, Engine::Machine).is_err());
        }
        "switch" => {
            let err = inv
                .inspect_stopped(&a, &manifest, Inspection::Preview)
                .unwrap_err();
            assert!(err.to_string().contains("Docker engine changed"), "{err:#}");
        }
        "reopen" => {
            let scope = inv.inspect_stopped(&a, &manifest, Inspection::Preview)?;
            assert_eq!(scope.containers.len(), 1);
            assert_eq!(scope.retained_volumes.len(), 1);
            let other = inv.inspect_stopped(&b, &manifest, Inspection::Preview)?;
            assert_eq!(other.containers.len(), 2);
            // A replacement worker on the original daemon must still
            // prove its claim and its network isolation. None are started.
            for (ws, mode, expected) in [
                (&a, "none".to_string(), "foreign Compose service labels"),
                (
                    &b,
                    format!("container:{}", scope.containers["web"]),
                    "stopped and private",
                ),
            ] {
                let owner = inv
                    .get(Uuid::parse_str(&ws.context.id)?)?
                    .unwrap()
                    .compose
                    .unwrap();
                let mut labels = owner.labels();
                if ws.context.id == a.context.id {
                    labels.insert("run.parcela.claim", Uuid::new_v4().to_string());
                }
                labels.insert("com.docker.compose.service", "worker".into());
                labels.insert("com.docker.compose.project", owner.project);
                let mut args = vec!["create".to_owned(), format!("--network={mode}")];
                for (k, v) in labels {
                    args.push(format!("--label={k}={v}"));
                }
                args.extend(["parcela-fixture:offline".into(), "never-start".into()]);
                docker(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
                let err = inv
                    .inspect_stopped(ws, &manifest, Inspection::Preview)
                    .unwrap_err();
                assert!(err.to_string().contains(expected), "{err:#}");
            }
        }
        _ => anyhow::bail!("unknown phase"),
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn project_never_passes_release_scripts_or_ambient_context_to_the_graph() -> Result<()> {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir()?;
    let ws = Workspace::fixture(crate::state::registry::Workspace {
        id: Uuid::new_v4().to_string(),
        project_id: "sample".into(),
        source: root.path().to_owned(),
        label: "example".into(),
        role: Role::Primary,
        hostname: "example.localhost".into(),
        generation: 1,
        vcs: "none".into(),
    })?;
    let text = "version: 1
project: sample
services:
  worker: {command: 'echo healthy', depends_on: [cache]}
  cache: {compose: {file: compose.yaml, services: [items]}}
hooks:
  setup: {command: 'do-setup', depends_on: [cache]}
";
    let manifest = Manifest::parse(text)?;
    let source = ws.context.source.join("compose.yaml");
    let body = "services:\n  items:\n    image: demo:local\n    network_mode: none\n    volumes: [items:/data]\nvolumes: {items: {}}\n";
    fs::write(&source, body)?;
    for target in [
        None,
        Some("unix:///tmp/someone.sock"),
        Some("tcp://engine:2375"),
        Some("unix:///run/user/0/docker.sock/../evil.sock"),
    ] {
        let inputs = BTreeMap::from([("DOCKER_HOST".into(), target.map(str::to_owned))]);
        assert!(Project::read(&ws, &manifest, &inputs).is_err());
    }
    let mut inputs =
        BTreeMap::from([("DOCKER_HOST".into(), Some("unix:///run/docker.sock".into()))]);
    let read =
        |variables: &BTreeMap<String, Option<String>>| Project::read(&ws, &manifest, variables);
    let project = read(&inputs)?.unwrap();
    assert_eq!(project.spec.volumes, ["items"]);
    assert!(project.host.compose().is_none());
    assert!(project.host.processes["worker"].depends_on.is_empty());
    assert!(
        project
            .host
            .hooks
            .setup
            .as_ref()
            .unwrap()
            .depends_on
            .is_empty()
    );
    assert!(
        project
            .host
            .processes
            .values()
            .all(|p| !p.command.contains("docker"))
    );
    assert!(manifest.compose().is_some());
    inputs.insert("DOCKER_CONTEXT".into(), Some("whatever".into()));
    assert!(read(&inputs).is_err());
    inputs.remove("DOCKER_CONTEXT");
    for field in [
        "privileged: true",
        "command: []",
        "ports: ['127.0.0.1:5432:5432']",
        "container_name: other",
        "build: .",
        "image: overridden",
        "env_file: .env",
        "labels: {unrelated: x}",
        "restart: always",
        "post_start: [{command: setup}]",
        "profiles: [docker]",
    ] {
        fs::write(
            &source,
            body.replace("    image:", &format!("    {field}\n    image:")),
        )?;
        assert!(read(&inputs).is_err(), "{field}");
    }
    for candidate in [
        body.replace("none", "host"),
        body.replace("items:/data", "/run/docker.sock:/docker.sock"),
        body.replace("items:/data", "items:/data:shared"),
        body.replace("items:/data", "items:/data/../system"),
        body.replace("items: {}", "items: {external: true}"),
        body.replace("items: {}", "items: {name: elsewhere}"),
        body.replace("demo:local", "$VARIABLE"),
        body.replace("items:/data", "other:/data"),
        format!("{body}include: [other.yaml]"),
        format!("{body}#{}", "a".repeat(65536)),
    ] {
        fs::write(&source, candidate)?;
        assert!(read(&inputs).is_err());
    }
    let old = ws.context.source.join("old.yaml");
    fs::write(&old, body)?;
    fs::remove_file(&source)?;
    symlink(old, &source)?;
    assert!(read(&inputs).is_err());
    Ok(())
}

#[test]
fn pin_covers_command_and_exact_volume_access_without_saving_arguments() -> Result<()> {
    let original = json!({
        "Image":"sha256:sample",
        "Config":{"Cmd":["private-command"],"Entrypoint":["boot"]},
        "Mounts":[
            {"Type":"volume","Destination":"/data","Name":"project_items","RW":false},
            {"Type":"volume","Destination":"/out","Name":"project_logs","RW":true}
        ]
    });
    let digest = recipe::inspect(&original)?;
    assert!(!digest.contains("private-command"));
    let mut changed = original.clone();
    changed["Mounts"].as_array_mut().unwrap().reverse();
    assert_eq!(recipe::inspect(&changed)?, digest);
    for (field, value) in [
        ("/Image", json!("sha256:other")),
        ("/Config/Cmd", json!(["another"])),
        ("/Config/Entrypoint", json!(["override"])),
        ("/Mounts/0/Name", json!("project_logs")),
        ("/Mounts/0/RW", json!(true)),
        ("/Mounts/0/Destination", json!("/mnt")),
    ] {
        let mut changed = original.clone();
        *changed.pointer_mut(field).unwrap() = value;
        assert_ne!(recipe::inspect(&changed)?, digest);
    }
    changed["Mounts"][0]["Type"] = json!("bind");
    assert!(recipe::inspect(&changed).is_err());
    Ok(())
}
