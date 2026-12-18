//! `parcela server ...`: the background HTTPS proxy shared by every environment.
use super::{
    args::{RelayCommand, ServerCommand},
    output::Output,
    render,
};
use anyhow::{Context, Result};
use parcela::{
    proxy::frontdoor::FrontDoor,
    proxy::router::{Router, VERSION},
    proxy::{self, Started, Status},
    state::registry::Registry,
};
use serde_json::{Value, json};
use std::path::Path;

/// An explicit `--port` is a port profile; otherwise the saved profile or the default.
fn requested(state: &Path, port: Option<u16>) -> Result<FrontDoor> {
    let saved = FrontDoor::load(state)?;
    if let Some(configured) = parcela::state::host::Host::current()?.proxy.port
        && port.is_some_and(|port| port != configured)
    {
        anyhow::bail!(
            "proxy.port is {configured} in the host config; change it with `parcela config set proxy.port N`"
        );
    }
    match port {
        Some(https) if saved.relay && https != saved.https => anyhow::bail!(
            "the port 443 relay sends to :{}; run `parcela relay uninstall` before moving the proxy",
            saved.https
        ),
        Some(https) => Ok(FrontDoor {
            https,
            relay: saved.relay,
        }),
        None => Ok(saved),
    }
}

/// Move a running proxy to `front_door`'s port. A stopped proxy starts there next time.
pub(super) fn move_running(state: &Path, front_door: FrontDoor) -> Result<()> {
    let Status::Running(router) = proxy::status(state)? else {
        return Ok(());
    };
    if router.front_door.https == front_door.https {
        return Ok(());
    }
    parcela::proxy::daemon::probe_listener(front_door.https)?;
    proxy::stop(state)?;
    proxy::start(state, &parcela::state::host::caddy(), front_door, true)?;
    parcela::paint::Paint::note(&format!(
        "the proxy moved to :{}; restart running environments to update their URLs",
        front_door.https
    ));
    Ok(())
}

/// Save `front_door` and restart a running proxy on it, so new URLs take effect.
fn switch(state: &Path, front_door: FrontDoor, out: Output) -> Result<i32> {
    front_door.save(state)?;
    if matches!(proxy::status(state)?, Status::Running(_)) {
        proxy::stop(state)?;
        proxy::start(state, &parcela::state::host::caddy(), front_door, true)?;
    }
    let report = json!({"front_door": front_door, "url": front_door.url("<name>.localhost")});
    out.emit(&report, |style| {
        format!(
            "{} URLs are now {}\n  Restart running environments to use them: {}\n",
            style.ok(),
            style.url(&front_door.url("<name>.localhost")),
            style.bold("parcela restart")
        )
    })?;
    Ok(0)
}

fn account(state: &Path) -> Value {
    // SAFETY: getuid takes no arguments and cannot fail.
    let uid = unsafe { libc::getuid() };
    json!({"uid": uid, "state_dir": state})
}

fn running(state: &Path, router: &Router) -> Value {
    let owner = proxy::owner(state);
    json!({
        "running": true,
        "account": account(state),
        "dashboard_url": router.url(proxy::dashboard::HOST),
        "front_door": router.front_door,
        "listening": router.front_door.describe(),
        "url": router.url("<name>.localhost"),
        "pid": owner.as_ref().map(|(daemon, _)| daemon.pid),
        "caddy_pid": owner.as_ref().map(|(_, caddy)| caddy.pid),
        "version": router.version,
        "version_warning": proxy::protocol_warning(router),
        "log": proxy::log_path(state),
        "owned_admin_verified": true,
        // Whether the system trust store accepts the CA; null before it exists.
        "trusted": proxy::trusted(state),
    })
}

fn stopped(state: &Path) -> Result<Value> {
    let front_door = FrontDoor::load(state)?;
    Ok(json!({
        "running": false,
        "account": account(state),
        "front_door": front_door,
        "listening": front_door.describe(),
        "url": front_door.url("<name>.localhost"),
        "parcela_version": VERSION,
        "log": proxy::log_path(state),
    }))
}

pub fn run(state: &Path, command: ServerCommand, out: Output) -> Result<i32> {
    match command {
        ServerCommand::Run { listen } => {
            let registry = Registry::open(state, true)?.context("cannot create the registry")?;
            let front_door = requested(registry.state_path(), listen.port)?;
            parcela::proxy::daemon::run(&registry, &listen.caddy(), front_door)
        }
        ServerCommand::Refresh => {
            let refreshed = proxy::refresh(state)?;
            out.emit(
                &json!({"refreshed": refreshed.is_some()}),
                |_| match refreshed {
                    Some(_) => {
                        "Updated the running server. Application processes keep running.\n".into()
                    }
                    None => "No server refresh needed.\n".into(),
                },
            )?;
            Ok(0)
        }
        ServerCommand::Reviews { config } => {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            {
                proxy::dashboard::reviews(state, &config)
            }
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            {
                let _ = config;
                anyhow::bail!("Team reviews require Linux x86_64")
            }
        }
        ServerCommand::Inbox => {
            let host = parcela::state::host::Host::current()?;
            let report = proxy::dashboard::app_inbox(&host.github).map_err(anyhow::Error::msg)?;
            out.emit(&report, |_| render::app_inbox(&report))?;
            Ok(0)
        }
        ServerCommand::Status => {
            let (report, code) = match proxy::status(state)? {
                Status::Running(router) => (running(state, &router), 0),
                Status::Stopped => (stopped(state)?, 1),
                Status::Unhealthy(error) => (
                    {
                        let mut report = stopped(state)?;
                        report["error"] = json!(format!("{error:#}"));
                        report
                    },
                    1,
                ),
            };
            out.emit(&report, |style| render::proxy_status(&report, style))?;
            Ok(code)
        }
        ServerCommand::Start { listen } => {
            Registry::open(state, true)?.context("cannot create the registry")?;
            let started = proxy::start(
                state,
                &listen.caddy(),
                requested(state, listen.port)?,
                listen.port.is_some(),
            )?;
            report_started(state, &started, out)
        }
        ServerCommand::Restart { listen } => {
            proxy::check_upgrade(state)?;
            Registry::open(state, true)?.context("cannot create the registry")?;
            // A proxy this Parcela cannot read still holds the saved port until it stops.
            let running = match proxy::status(state)? {
                Status::Running(router) => Some(router.front_door),
                Status::Unhealthy(_) => Some(FrontDoor::load(state)?),
                Status::Stopped => None,
            };
            let front_door = match (listen.port, running) {
                (Some(_), _) => requested(state, listen.port)?,
                (None, Some(running)) => running,
                (None, None) => FrontDoor::load(state)?,
            };
            // Refuse a busy new port before stopping the proxy that works.
            if running.map(|running| running.https) != Some(front_door.https) {
                parcela::proxy::daemon::probe_listener(front_door.https)?;
            }
            proxy::stop(state)?;
            let started = proxy::start(state, &listen.caddy(), front_door, true)?;
            report_started(state, &started, out)
        }
        ServerCommand::Stop => {
            let stopped = proxy::stop(state)?;
            let running = match Registry::open(state, false)? {
                Some(registry) => registry
                    .sessions()?
                    .iter()
                    .filter(|session| {
                        session.status != parcela::state::registry::SessionStatus::Stopped
                    })
                    .count(),
                None => 0,
            };
            if stopped && running > 0 {
                parcela::paint::Paint::note(&format!(
                    "{running} running environment(s) lose their URLs until `parcela server start` or the next `parcela up`"
                ));
            }
            let report = json!({"stopped": stopped, "running": false});
            out.emit(&report, |style| render::proxy_stopped(&report, style))?;
            Ok(0)
        }
    }
}

/// `parcela relay [status|install|uninstall]`: the system relay from 443 and 80 to the proxy.
pub fn relay(state: &Path, command: RelayCommand, out: Output) -> Result<i32> {
    use parcela::proxy::relay::shared;
    match command {
        RelayCommand::Install {
            shared_lan: Some(path),
            ..
        } => {
            shared::install(&path)?;
            out.emit(&json!({"shared_lan": shared::status()}), |_| {
                "Shared LAN relay installed. Restart the selected LAN shares.\n".to_owned()
            })?;
            Ok(0)
        }
        RelayCommand::Uninstall { shared_lan: true } => {
            shared::uninstall()?;
            out.emit(&json!({"shared_lan": null}), |_| {
                "Shared LAN relay removed.\n".to_owned()
            })?;
            Ok(0)
        }
        RelayCommand::Install {
            lan: true,
            interface,
            ..
        } => {
            Registry::open(state, true)?.context("cannot create the registry")?;
            let redirect = parcela::proxy::relay::install_lan(
                state,
                FrontDoor::load(state)?,
                interface.as_deref(),
            )?;
            let report = json!({"lan": redirect});
            out.emit(&report, |style| {
                format!(
                    "{} Shared .local URLs are now {}\n  Restart LAN-shared environments to use them: {}\n",
                    style.ok(),
                    style.url("https://<name>.local"),
                    style.bold("parcela restart --lan")
                )
            })?;
            Ok(0)
        }
        RelayCommand::Install { lan: false, .. } => {
            Registry::open(state, true)?.context("cannot create the registry")?;
            let front_door = parcela::proxy::relay::install(state, FrontDoor::load(state)?)?;
            switch(state, front_door, out)
        }
        RelayCommand::Uninstall { shared_lan: false } => {
            let front_door = parcela::proxy::relay::uninstall(FrontDoor::load(state)?)?;
            switch(state, front_door, out)
        }
        RelayCommand::Status => {
            let (installed, http) = parcela::proxy::relay::status();
            let front_door = FrontDoor::load(state)?;
            let relayed = parcela::proxy::relay::target().filter(|_| installed);
            let target = relayed.unwrap_or(front_door.https);
            let lan = parcela::proxy::relay::lan();
            let shared_lan = shared::status();
            let report = json!({
                "installed": installed,
                "http": http,
                "location": parcela::proxy::relay::location(),
                "target": target,
                "proxy_port": front_door.https,
                "lan": lan,
                "shared_lan":shared_lan,
            });
            out.emit(&report, |style| {
                let ports = if http { ":443 and :80" } else { ":443" };
                let lan = match &lan {
                    None => String::new(),
                    Some(lan) => {
                        let ports = if lan.http { ":443 and :80" } else { ":443" };
                        let moved = if lan.target == front_door.https {
                            String::new()
                        } else {
                            format!(
                                "{}\n",
                                style.dim(&format!(
                                    "This proxy is on :{}, so its .local URLs keep the port.",
                                    front_door.https
                                ))
                            )
                        };
                        format!(
                            "{} LAN redirect installed: {ports} on {} to :{}\n{moved}",
                            style.ok(),
                            lan.interface,
                            lan.target
                        )
                    }
                };
                let relay = match relayed {
                    None if !installed => format!(
                        "Relay not installed\n{}\n",
                        style.dim("Serve URLs without a port with `parcela relay install`.")
                    ),
                    Some(target) if target != front_door.https => format!(
                        "{} Relaying {ports} to :{target}\n{}\n",
                        style.ok(),
                        style.dim(&format!(
                            "This proxy is on :{}, so its URLs keep the port.",
                            front_door.https
                        ))
                    ),
                    _ => format!("{} Relaying {ports} to :{target}\n", style.ok()),
                };
                let shared = shared_lan.map_or_else(String::new, |s| {
                    format!(
                        "Shared LAN relay: {}\n",
                        s["detail"].as_str().unwrap_or("unknown")
                    )
                });
                relay + &lan + &shared
            })?;
            Ok(0)
        }
    }
}

fn report_started(state: &Path, started: &Started, out: Output) -> Result<i32> {
    let mut report = running(state, started.router());
    report["already_running"] = json!(matches!(started, Started::Already(_)));
    if let Some(warning) = report["version_warning"].as_str() {
        parcela::paint::Paint::note(warning);
    }
    out.emit(&report, |style| render::proxy_status(&report, style))?;
    Ok(0)
}

pub enum TrustAction {
    Trust,
    Print,
    Export,
    Fingerprint,
    Remove,
}

impl TrustAction {
    pub fn from_flags(print: bool, export: bool, fingerprint: bool, remove: bool) -> Self {
        match (print, export, fingerprint, remove) {
            (true, ..) => Self::Print,
            (_, true, ..) => Self::Export,
            (_, _, true, _) => Self::Fingerprint,
            (.., true) => Self::Remove,
            _ => Self::Trust,
        }
    }
}

/// `parcela trust`: trusts or untrusts the CA on request. The only other path is `offer_trust`.
pub fn trust(state: &Path, action: TrustAction, caddy: &str) -> Result<i32> {
    use std::io::IsTerminal;

    let certificate = proxy::certificate(state);
    let missing = || {
        format!(
            "no certificate authority yet at {}; start the proxy with `parcela server start`",
            certificate.display()
        )
    };
    match action {
        TrustAction::Print => {
            anyhow::ensure!(certificate.is_file(), missing());
            println!("{}", certificate.display());
            return Ok(0);
        }
        TrustAction::Export => {
            let pem = std::fs::read_to_string(&certificate).with_context(missing)?;
            print!("{pem}");
            return Ok(0);
        }
        TrustAction::Fingerprint => {
            println!("{}", proxy::fingerprint(&proxy::certificate_der(state)?));
            return Ok(0);
        }
        TrustAction::Trust | TrustAction::Remove => {}
    }
    anyhow::ensure!(
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        "parcela trust requires a terminal; run it directly in a terminal to approve system trust"
    );
    if matches!(action, TrustAction::Remove) {
        anyhow::ensure!(certificate.is_file(), missing());
        proxy::remove_trust(state, caddy)?;
        return Ok(0);
    }
    Registry::open(state, true)?.context("cannot create the registry")?;
    proxy::ensure_running(state, "<name>.localhost")?;
    proxy::install_trust(state, caddy)?;
    Ok(0)
}
