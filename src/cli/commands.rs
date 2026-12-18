use super::{
    args::{Cli, Command, Global},
    output::Output,
};
use anyhow::{Context, Result, ensure};
use parcela::{
    environment::lifecycle,
    project::config::{Manifest, locate},
    project::startup,
    proxy::frontdoor::FrontDoor,
    state::registry::{NOT_STARTED, Registry, Workspace},
};
use std::path::{Path, PathBuf};

pub(super) fn state_dir(explicit: Option<PathBuf>) -> Result<PathBuf> {
    let path = if let Some(path) = explicit {
        path
    } else if let Some(path) = std::env::var_os("PARCELA_STATE_DIR") {
        path.into()
    } else if let Some(path) = std::env::var_os("XDG_STATE_HOME") {
        let path = PathBuf::from(path);
        ensure!(path.is_absolute(), "XDG_STATE_HOME must be absolute");
        path.join("parcela")
    } else {
        PathBuf::from(std::env::var_os("HOME").context("HOME missing; set --state-dir")?)
            .join(".local/state/parcela")
    };
    ensure!(
        !path.as_os_str().is_empty(),
        "state directory must not be empty"
    );
    Ok(path)
}
pub(super) fn project(path: &Path) -> Result<(PathBuf, Manifest)> {
    let source = locate(path)?;
    let manifest = Manifest::load(&source.join("parcela.yaml"))?;
    Ok((source, manifest))
}
/// The environment `--workspace ID` names, else the one registered for the checkout at `path`.
pub(super) fn target_workspace(
    registry: &Registry,
    path: &Path,
    id: Option<uuid::Uuid>,
) -> Result<Workspace> {
    match id {
        Some(id) => by_id(registry, id),
        None => {
            let (source, _) = project(path)?;
            registry.registered(&source)
        }
    }
}
/// The environment `selector` names: its ID, one of its URLs or hostnames, with or without
/// `.localhost`, `.local` and the port, or its name when only one environment has it.
fn select(registry: &Registry, selector: &str) -> Result<Workspace> {
    if let Ok(id) = uuid::Uuid::parse_str(selector) {
        return by_id(registry, id);
    }
    let lower = selector.to_ascii_lowercase();
    let host = lower
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split(['/', ':'])
        .next()
        .unwrap_or_default();
    let label = |host: &str| -> String {
        host.strip_suffix(".localhost")
            .or_else(|| host.strip_suffix(".local"))
            .unwrap_or(host)
            .to_owned()
    };
    let wanted = label(host);
    let workspaces = registry.list(None)?;
    for workspace in &workspaces {
        let hosts = registry.hosts(&workspace.id)?;
        if hosts
            .values()
            .chain([&workspace.hostname])
            .any(|host| label(host) == wanted)
        {
            return Ok(workspace.clone());
        }
    }
    let mut named: Vec<_> = workspaces
        .into_iter()
        .filter(|workspace| workspace.label == selector)
        .collect();
    match named.len() {
        0 => anyhow::bail!(unknown_environment(selector)),
        1 => Ok(named.remove(0)),
        _ => anyhow::bail!(
            "{selector} names {} environments; use one of: {}",
            named.len(),
            named
                .iter()
                .map(|workspace| label(&workspace.hostname))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}
fn unknown_environment(selector: &str) -> String {
    match uuid::Uuid::parse_str(selector) {
        Ok(_) => UNKNOWN_ID.to_owned(),
        Err(_) => format!("no environment named {selector}; list environments with parcela status"),
    }
}
const UNKNOWN_ID: &str = "unknown environment ID; list environments with parcela status";
fn by_id(registry: &Registry, id: uuid::Uuid) -> Result<Workspace> {
    registry
        .list(None)?
        .into_iter()
        .find(|workspace| workspace.id == id.to_string())
        .context(UNKNOWN_ID)
}
/// Open the registry for writing, which creates it on first use.
pub(super) fn writable(state: &Path) -> Result<Registry> {
    Registry::open(state, true)?.context(NOT_STARTED)
}
/// `parcela` alone: status inside a started checkout, otherwise the next command to run.
pub fn bare(global: Global) -> Result<i32> {
    let out = Output::detect(global.json);
    if global.workspace.is_some() {
        return run(
            Cli::new(
                global,
                Command::Status {
                    current: false,
                    idle: None,
                },
            ),
            &Default::default(),
        );
    }
    let hint = match parcela::project::config::find_manifest_root(&global.path)? {
        None => {
            "No parcela.yaml here. Preview with `parcela init --dry-run`, then create it with `parcela init`."
        }
        Some(source) => {
            Manifest::load(&source.join("parcela.yaml"))?;
            let registered = Registry::open(&state_dir(global.state_dir.clone())?, false)?
                .is_some_and(|registry| registry.registered(&source).is_ok());
            if registered {
                return run(
                    Cli::new(
                        global,
                        Command::Status {
                            current: true,
                            idle: None,
                        },
                    ),
                    &Default::default(),
                );
            }
            "Not started yet. Run `parcela up --no-share` for a local start."
        }
    };
    out.emit(&serde_json::json!({"hint": hint}), |_| {
        format!("{hint}\nSee `parcela --help` for every command.\n")
    })?;
    Ok(0)
}

pub fn run(mut cli: Cli, matches: &clap::ArgMatches) -> Result<i32> {
    // Clap conflicts also count environment defaults. Only explicit flags
    // are contradictory. --no-share must still suppress inherited sharing.
    if let Some(("sharing" | "up" | "restart" | "create", args)) = matches.subcommand()
        && args.get_flag("no_share")
    {
        ensure!(
            !["lan", "lan_ip", "tailscale", "domains", "domain_port"]
                .iter()
                .any(|id| args.value_source(id) == Some(clap::parser::ValueSource::CommandLine)),
            "--no-share cannot be combined with explicit sharing options"
        );
    }
    let out = Output::detect(cli.json);
    let instructions = match cli.command {
        Command::Skill => Some(include_str!("../../.agents/skills/parcela/SKILL.md")),
        Command::Init { prompt: true, .. } => Some(super::init::agent_prompt()?),
        _ => None,
    };
    if let Some(text) = instructions {
        use std::io::Write;
        std::io::stdout().lock().write_all(text.as_bytes())?;
        return Ok(0);
    }
    if let Command::Completion { shell } = cli.command {
        use clap::CommandFactory;
        clap_complete::generate(
            shell,
            &mut super::args::Args::command(),
            "parcela",
            &mut std::io::stdout(),
        );
        return Ok(0);
    }
    if let Command::ComposeForward { service, port } = &cli.command {
        parcela::project::compose::forward(service, *port)?;
        return Ok(0);
    }
    if let Command::Upgrade { nightly } = cli.command {
        return super::upgrade::run(nightly, &state_dir(cli.state_dir)?);
    }
    let state = state_dir(cli.state_dir)?;
    let mut id = None;
    if let Some(selector) = &cli.workspace
        && !matches!(
            cli.command,
            Command::Init { .. }
                | Command::Telemetry { .. }
                | Command::Config { .. }
                | Command::Server { .. }
                | Command::Ui
                | Command::Relay { .. }
                | Command::Devices { .. }
                | Command::Autostart { .. }
        )
    {
        let registry =
            Registry::open(&state, false)?.with_context(|| unknown_environment(selector))?;
        let workspace = select(&registry, selector)?;
        // A selector pins the checkout. Never resolve a redirected directory
        // or fall back to a parent manifest for a command that uses its code.
        if matches!(
            cli.command,
            Command::Run { .. }
                | Command::Sharing { .. }
                | Command::Up { .. }
                | Command::Restart { service: None, .. }
                | Command::Task { .. }
                | Command::Create(_)
                | Command::Snapshot { .. }
                | Command::Restore { .. }
        ) {
            registry.check_source(&workspace)?;
            ensure!(
                workspace.source.join("parcela.yaml").is_file(),
                "selected checkout has no parcela.yaml"
            );
        }
        id = Some(uuid::Uuid::parse_str(&workspace.id)?);
        cli.path = workspace.source;
    }
    let reader = || -> Result<(Registry, Workspace)> {
        let Some(registry) = Registry::open(&state, false)? else {
            // Report a missing parcela.yaml before the unstarted checkout.
            project(&cli.path)?;
            anyhow::bail!(NOT_STARTED);
        };
        let workspace = target_workspace(&registry, &cli.path, id)?;
        Ok((registry, workspace))
    };
    match cli.command {
        Command::Skill
        | Command::Upgrade { .. }
        | Command::Completion { .. }
        | Command::ComposeForward { .. } => unreachable!("handled above"),
        Command::Register { naming, reconnect } => {
            ensure!(
                cli.workspace.is_none(),
                "register takes a checkout path; use --path instead of --workspace"
            );
            let (source, manifest) = project(&cli.path)?;
            let workspace = if let Some(selector) = reconnect {
                let existing = Registry::open(&state, false)?
                    .with_context(|| unknown_environment(&selector))?;
                let workspace = select(&existing, &selector)?;
                writable(&state)?.reconnect(workspace, &source, &manifest)?
            } else {
                startup::Request::from(naming)
                    .register(&state, &manifest, &source, |_| Ok(()))?
                    .1
            };
            out.emit(&workspace, |style| {
                format!(
                    "{} Registered {} at {}\n",
                    style.ok(),
                    workspace.hostname,
                    workspace.source.display()
                )
            })?;
            Ok(0)
        }
        Command::Create(options) => {
            // Ambient sharing settings do not turn a stopped preview into a run.
            if !options.up {
                let args = matches
                    .subcommand_matches("create")
                    .expect("create arguments");
                for flag in [
                    "lan",
                    "lan_ip",
                    "tailscale",
                    "domains",
                    "domain_port",
                    "no_share",
                ] {
                    ensure!(
                        args.value_source(flag) != Some(clap::parser::ValueSource::CommandLine),
                        "sharing flags on create require --up"
                    );
                }
            }
            super::environments::create(&state, &cli.path, options, out)
        }
        Command::Snapshot { name } => {
            let (registry, workspace) = reader()?;
            let (_, manifest) = project(&workspace.source)?;
            super::environments::snapshot(&registry, &manifest, &workspace, &name, out)
        }
        Command::Restore { name } => {
            let (registry, workspace) = reader()?;
            let (_, manifest) = project(&workspace.source)?;
            super::environments::restore(&registry, &manifest, &workspace, &name, out)
        }
        Command::Init {
            name,
            command,
            dry_run,
            ..
        } => {
            let front_door = FrontDoor::load(&state)?;
            super::init::run(
                &cli.path,
                name.as_deref(),
                command.as_deref(),
                front_door,
                dry_run,
                if dry_run && !cli.json {
                    Output::Human
                } else {
                    out
                },
            )?;
            Ok(0)
        }
        Command::Doctor { caddy } => {
            let ready = super::doctor::run(
                super::doctor::Probes {
                    path: &cli.path,
                    state: &state,
                    caddy: caddy.as_deref(),
                },
                out,
            )?;
            Ok(if ready { 0 } else { 1 })
        }
        Command::Server { command } => super::proxy::run(
            &state,
            command.unwrap_or(super::args::ServerCommand::Status),
            out,
        ),
        Command::Telemetry { command } => super::telemetry::run(
            &state,
            command.unwrap_or(super::args::TelemetryCommand::Status),
            out,
        ),
        Command::Config { command } => super::config::run(
            &state,
            command.unwrap_or(super::args::ConfigCommand::List),
            out,
        ),
        Command::Autostart { command } => super::autostart::run(
            &state,
            command.unwrap_or(super::args::AutostartCommand::Status),
            out,
        ),
        Command::Devices { command } => super::devices::run(
            &state,
            command.unwrap_or(super::args::DevicesCommand::List),
            out,
        ),
        Command::Relay { command } => super::proxy::relay(
            &state,
            command.unwrap_or(super::args::RelayCommand::Status),
            out,
        ),
        Command::Trust {
            print,
            export,
            fingerprint,
            remove,
            caddy,
        } => super::proxy::trust(
            &state,
            super::proxy::TrustAction::from_flags(print, export, fingerprint, remove),
            &caddy.unwrap_or_else(parcela::state::host::caddy),
        ),
        Command::Run {
            naming,
            backend_port,
            readiness_timeout,
            argv,
        } => super::start::literal(
            &state,
            &cli.path,
            &naming.into(),
            backend_port,
            readiness_timeout,
            &argv,
        ),
        Command::Bookmark { host } => super::bookmark::run(&state, &host, out),
        Command::Sharing { naming, sharing } => super::sharing::preview(
            &state,
            &cli.path,
            naming.into(),
            sharing,
            matches
                .subcommand_matches("sharing")
                .expect("sharing arguments"),
            out,
        ),
        Command::Up { naming, options } => {
            super::start::start(&state, &cli.path, options.start(Some(naming))?, out)
        }
        Command::Restart {
            service: None,
            options,
        } => super::start::start(&state, &cli.path, options.start(None)?, out),
        Command::Restart {
            service: Some(service),
            ..
        } => {
            let args = matches
                .subcommand_matches("restart")
                .expect("restart arguments");
            for flag in [
                "detach",
                "ttl",
                "setup",
                "backend_port",
                "readiness_timeout",
                "launch_file",
                "lan",
                "lan_ip",
                "tailscale",
                "domains",
                "domain_port",
                "no_share",
            ] {
                ensure!(
                    args.value_source(flag) != Some(clap::parser::ValueSource::CommandLine),
                    "restart SERVICE preserves the live run and takes no startup or sharing flags"
                );
            }
            let registry = Registry::open(&state, false)?.context(NOT_STARTED)?;
            let workspace = match id {
                Some(id) => by_id(&registry, id)?,
                None => registry.registered(&locate(&cli.path)?)?,
            };
            super::lifecycle::restart_service(&registry, &workspace, &service, out)
        }
        Command::Recover { detach } => {
            let (existing, workspace) = reader()?;
            super::lifecycle::recover(&state, existing, &workspace, detach, out)
        }
        Command::Down {
            idle: Some(seconds),
            ..
        } => {
            ensure!(
                id.is_some(),
                "select one preview with --workspace ENV after reviewing `parcela status --idle`"
            );
            let (registry, workspace) = reader()?;
            super::idle::stop(&registry, &workspace, seconds, out)
        }
        Command::Down {
            all: true,
            all_projects,
            ..
        }
        | Command::Down {
            all_projects: all_projects @ true,
            ..
        } => {
            let project = if all_projects {
                None
            } else {
                Some(project(&cli.path)?.1.project.id)
            };
            super::inventory::down_all(&state, project.as_deref(), out)
        }
        Command::Down { release_stale, .. } => {
            if release_stale.is_some() {
                ensure!(
                    cli.workspace
                        .as_deref()
                        .is_some_and(|w| uuid::Uuid::parse_str(w).is_ok()),
                    "use the exact workspace ID and run number from parcela status"
                );
            }
            let (registry, workspace) = reader()?;
            super::lifecycle::down(&registry, &workspace, release_stale, out)
        }
        Command::Ui => super::lifecycle::ui(&state, out),
        Command::Wait { timeout } => {
            let (registry, workspace) = reader()?;
            super::wait::run(registry, workspace, timeout, out)
        }
        Command::Status {
            idle: Some(seconds),
            ..
        } => {
            ensure!(
                id.is_none(),
                "status --idle reviews previews across this account"
            );
            super::idle::review(&state, seconds, out)
        }
        Command::Status { current: false, .. } if id.is_none() => {
            super::inventory::list(&state, &cli.path, out)?;
            Ok(0)
        }
        Command::Status { .. } => {
            let (registry, workspace) = reader()?;
            super::lifecycle::status(&registry, &workspace, out)
        }
        Command::Logs {
            service,
            tail,
            follow: true,
        } => {
            let (registry, workspace) = reader()?;
            lifecycle::follow_logs(&registry, &workspace, service.as_deref(), tail)?;
            Ok(0)
        }
        Command::Logs { service, tail, .. } => {
            let (registry, workspace) = reader()?;
            super::lifecycle::logs(&registry, &workspace, service.as_deref(), tail as usize)
        }
        Command::Browse { targets } => super::lifecycle::browse(&targets, out),
        Command::Url { service } => {
            let (registry, workspace) = reader()?;
            super::lifecycle::url(&registry, &workspace, service.as_deref())
        }
        Command::Open { service } => {
            let (registry, workspace) = reader()?;
            super::lifecycle::open(&registry, &workspace, service.as_deref(), out)
        }
        Command::Rm {
            orphans: true,
            data,
            ..
        } => super::inventory::orphans(&state, data, out),
        Command::Rm {
            prune,
            data,
            dry_run,
            ..
        } => super::inventory::remove(&state, &cli.path, id, prune, data, dry_run, out),
        Command::Task { name, args } => super::lifecycle::task(&state, &cli.path, &name, &args),
        Command::Context(naming) => super::lifecycle::context(&state, &cli.path, naming, id, out),
    }
}

impl super::args::StartOptions {
    fn start(self, naming: Option<super::args::Naming>) -> Result<super::start::Start> {
        Ok(super::start::Start {
            restart: naming.is_none(),
            expires_at_unix_ms: self.expires_at_unix_ms,
            request: naming.map(Into::into).unwrap_or_default(),
            backend_port: self.backend_port,
            readiness_timeout: self.readiness_timeout,
            detach: self.detach,
            setup: self.setup,
            no_share: self.sharing.no_share,
            share: self.sharing.request()?,
            launch_file: self.launch_file,
        })
    }
}
