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
