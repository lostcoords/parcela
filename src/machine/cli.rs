//! The release candidate is a separate build, with one HTTPS implementation.
//! Administrative commands run before any account or project discovery.
use super::edge::protocol::Audience;
use super::{
    account::{self, Command as UserCommand, Target},
    checkout, edge, install, ipc, policy, trust,
};
use crate::project::checkout::native_project_root;
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::{
    io::{IsTerminal, Write},
    path::PathBuf,
};
use uuid::Uuid;

#[derive(Parser)]
#[command(name="parcela",version=ipc::RELEASE,about="Run each checkout on its own local HTTPS origin")]
struct Cli {
    /// Select a checkout by directory.
    #[arg(
        short = 'C',
        global = true,
        value_name = "PATH",
        conflicts_with = "workspace"
    )]
    directory: Option<PathBuf>,
    /// Select a registered workspace, even after its checkout moved.
    #[arg(short = 'w', long, global = true, value_name = "ID")]
    workspace: Option<Uuid>,
    /// Print structured results for automation.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Review the current project or preview a new parcela.yaml.
    Init(checkout::Init),
    /// Create a sibling Git worktree or jj workspace without starting it.
    Create(checkout::Create),
    /// Reconnect a stopped workspace (-w ID) after moving its original checkout.
    Reconnect {
        /// Physical path to the moved directory containing parcela.yaml.
        path: PathBuf,
    },
    /// Start locally and wait for the app and its HTTPS routes to be ready.
    ///
    /// Start inside the checkout with your usual tools active. A new run saves
    /// eligible directories from PATH for dashboard starts. Starting from
    /// elsewhere uses the checkout's saved list or /usr/local/bin:/usr/bin:/bin.
    ///
    /// Apps use a separate HOME. Parcela doesn't copy the rest of your shell
    /// environment. To override PATH, use the file shown by parcela init --inputs.
    Up,
    /// Stop this run. Cancelling a final hook cannot undo its effects.
    Down {
        /// Refuse to stop a different or later run.
        #[arg(long, value_name = "ID")]
        if_run: Option<Uuid>,
        /// After reboot, confirm external cleanup without replaying service
        /// commands. Parcela still checks and stops assigned Compose containers.
        #[arg(long, requires = "if_run")]
        confirm_previous_stop: bool,
    },
    /// Show the selected workspace, or all workspaces outside a project.
    Status {
        /// Wait for fresh readiness and route confirmation for this run.
        #[arg(long)]
        wait: bool,
        /// List this repository's checkouts without starting or registering anything.
        #[arg(long, conflicts_with = "wait")]
        worktrees: bool,
    },
    /// Show recent service and hook output.
    Logs {
        /// A service name or hooks_teardown for a final hook.
        service: Option<String>,
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: usize,
    },
    /// Print a short-lived one-use link to the account dashboard.
    Ui {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        /// Pair a private dashboard device in this terminal.
        #[arg(long, conflicts_with_all = ["devices", "revoke"])]
        pair: bool,
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        /// List this account's saved control devices and recent decisions, even offline.
        #[arg(long, conflicts_with = "revoke")]
        devices: bool,
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        /// Revoke one control device. Offline, suspend it locally and repeat after reconnection.
        #[arg(long, value_name = "NODE")]
        revoke: Option<String>,
    },
    /// Inspect the installation and account without starting anything.
    #[command(
        after_help = "Optional ~/.config/parcela/config.yaml (directory 0700, file 0600) requires version: 1. Set max_runs to lower your run limit or choose data_location (installation or home) for new registrations. Existing checkouts keep their data location."
    )]
    Doctor,
    /// Share one live HTTP service on an approved private network. Each visitor needs approval.
    Share {
        #[arg(value_enum)]
        audience: Audience,
        /// Required with --json or without a terminal. Omit to select interactively.
        service: Option<String>,
    },
    /// End one grant or all grants for this run. Local services stay up.
    Unshare {
        /// Refuse to end sharing for a different or later run.
        #[arg(long, value_name = "ID")]
        if_run: Option<Uuid>,
        /// End only this grant from parcela status. Requires --if-run.
        #[arg(long, value_name = "ID", requires = "if_run")]
        grant: Option<Uuid>,
    },
    /// Provision the installation and enroll accounts as administrator.
    Install(install::Install),
    /// Remove the machine services and retain account data.
    Uninstall(install::Uninstall),
    /// Inspect the installation CA or approve trust at a system password prompt.
    Trust(trust::Trust),
    #[command(name = "_trust", hide = true)]
    TrustAdmin(trust::TrustAdmin),
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    #[command(name = "__enroll-tailnet", hide = true)]
    EnrollTailnet { name: String },
    #[command(name = "__edge", hide = true)]
    Edge,
    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    #[command(name = "__review", hide = true)]
    Review,
    #[command(name = "__issuer", hide = true)]
    Issuer,
    #[command(name = "__agent", hide = true)]
    Agent {
        #[arg(long)]
        boot: Option<Uuid>,
    },
    #[command(name = "__owner", hide = true)]
    Owner {
        workspace_id: Uuid,
        run: Uuid,
        #[arg(long)]
        recover: bool,
    },
}

fn service<T>(future: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .max_blocking_threads(32)
        .enable_all()
        .build()?
        .block_on(future)
}

fn emit(text: &str) -> Result<()> {
    let mut output = std::io::stdout().lock();
    output.write_all(text.as_bytes())?;
    if !text.ends_with('\n') {
        output.write_all(b"\n")?;
    }
    Ok(())
}

fn expiry(value: &Value) -> String {
    value
        .as_i64()
        .and_then(|s| time::OffsetDateTime::from_unix_timestamp(s).ok())
        .map(|d| {
            format!(
                "{} {:02}:{:02}:{:02} UTC",
                d.date(),
                d.hour(),
                d.minute(),
                d.second()
            )
        })
        .unwrap_or_default()
}

fn summary(value: &Value) -> String {
    if let Some(items) = value.as_array() {
        if items.is_empty() {
            return "No registered workspaces. Review a checkout with parcela init, then run parcela up.".into();
        }
        return items.iter().map(summary).collect::<Vec<_>>().join("\n");
    }
    let field = |k: &str| value[k].as_str().unwrap_or("");
    let mut lines = vec![format!(
        "{}  {}  {}",
        field("name"),
        field("state"),
        field("path").escape_debug()
    )];
    if let Some(outcome) = value["teardown"].as_str() {
        lines.push(format!(
            "  Teardown {outcome}. Inspect the log and any external effects."
        ));
    }
    if let Some(detail) = value["teardown_error"].as_str()
        && detail != field("reason")
    {
        lines.push(format!("  {}", detail.escape_debug()));
    }
    for key in ["reason", "warning"] {
        if !field(key).is_empty() {
            lines.push(format!("  {}", field(key)));
        }
    }
    if let Some(waiting) = value["waiting"].as_array() {
        for row in waiting.iter().filter_map(Value::as_str) {
            lines.push(format!("  {}", row.escape_debug()));
        }
    }
    if let Some(state) = value["checkout_state"].as_str()
        && state != "verified"
    {
        lines.push(format!("  Checkout {state}"));
    }
    if let Some(endpoints) = value["endpoints"].as_array() {
        for ep in endpoints {
            lines.push(format!(
                "  {}  {}  {}",
                ep["service"].as_str().unwrap_or(""),
                ep["url"].as_str().unwrap_or(""),
                ep["route"].as_str().unwrap_or("")
            ));
        }
    }
    if let Some(shares) = value["shares"].as_array() {
        for share in shares {
            let get = |key: &str| share[key].as_str().unwrap_or("");
            lines.push(format!(
                "  {}  {}  {}  {}  expires {}",
                get("service"),
                get("audience"),
                get("url"),
                get("state"),
                expiry(&share["expires_at"])
            ));
            if let (Some(workspace), Some(run), Some(grant)) = (
                value["workspace"].as_str(),
                share["run"].as_str(),
                share["id"].as_str(),
            ) {
                lines.push(format!(
                    "  parcela -w {workspace} unshare --grant {grant} --if-run {run}"
                ));
            }
            if let Some(certificate) = share.get("certificate") {
                lines.push(format!(
                    "  App certificate expires {}",
                    expiry(&certificate["expires_at"])
                ));
                if certificate["state"] == "renewal_pending" {
                    lines.push("  Renewal pending. Ask the administrator to check the replacement certificate and key before expiry.".into());
                }
            }
            let hint = match get("state") {
                "published" => {
                    "Compare visitor codes under Browser access in parcela ui. Check the app in the visitor browser."
                }
                "verifying" => {
                    "Checking device, private route and HTTPS. Wait for published in parcela status."
                }
                "private_route_timeout"
                | "private_route_lost"
                | "private_route_unavailable"
                | "device_unavailable" => {
                    "Check the private device and DNS assignment with the administrator, then share again."
                }
                "private_certificate_unavailable" => {
                    "Check the exact private name, certificate chain and validity with the administrator."
                }
                "private_dns_unavailable" => {
                    "Ask the administrator to check that this name resolves only to the embedded device, then share again."
                }
                "service_approval_required" => {
                    "Ask the administrator to check approval of this exact Service, TCP 443, the assigned IPs and the sole device host."
                }
                "mdns_withdrawal_pending" | "tailnet_withdrawal_pending" | "drain_pending" => {
                    lines.push(format!(
                        "  Admission has closed. Recheck with parcela -w {} status. For this grant only, open parcela ui and choose Manage access, then Clear notice.",
                        field("workspace")
                    ));
                    continue;
                }
                "tailnet_withdrawal_failed" => {
                    "The private advertisement could not be withdrawn. Ask the administrator to check the device before retrying."
                }
                "announcing" => "Waiting for mDNS. Check parcela status before sharing the link.",
                "mdns_conflict" => {
                    "Another device uses this name. End access and resolve the conflict before sharing again."
                }
                "mdns_unavailable" | "mdns_timeout" => {
                    "Check Avahi on the selected interface, then share again."
                }
                "lan_interface_lost" => "Check the installed LAN address, then share again.",
                _ => "Access ended. Share again to issue a new grant.",
            };
            lines.push(format!("  {hint}"));
        }
    }
    lines.push(format!("  {}  ·  {}", field("workspace"), field("next")));
    lines.join("\n")
}

fn select_http(
    current: &Value,
    service: Option<String>,
    interactive: bool,
    audience: Audience,
) -> Result<String> {
    let names: Vec<_> = current["endpoints"]
        .as_array()
        .context("no HTTP endpoints")?
        .iter()
        .filter(|ep| ep["route"] == "published")
        .filter_map(|ep| ep["service"].as_str())
        .collect();
    if let Some(name) = service {
        ensure!(
            names.contains(&name.as_str()),
            "select a running HTTP service"
        );
        return Ok(name);
    }
    if interactive && let [name] = names.as_slice() {
        return Ok((*name).to_owned());
    }
    ensure!(!names.is_empty(), "no running HTTP service");
    let network = match audience {
        Audience::Lan => "lan",
        Audience::Tailnet => "tailnet",
    };
    let choices = names.join(", ");
    ensure!(
        interactive,
        "choose a service with parcela share {network} SERVICE ({choices})"
    );
    eprint!("Share which service ({choices})? ");
    std::io::stderr().flush()?;
    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    ensure!(names.contains(&input.trim()), "no service selected");
    Ok(input.trim().to_owned())
}

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
fn device_summary(value: &Value) -> Result<String> {
    if let Some(node) = value["revoked"].as_str() {
        return Ok(format!("Revoked control device {node}."));
    }
    if let Some(node) = value["suspended"].as_str() {
        let next = value["next"]
            .as_str()
            .context("missing removal instructions")?;
        return Ok(format!(
            "Suspended {node} locally. Removal is pending.\n{next}"
        ));
    }
    let url = value["dashboard"]
        .as_str()
        .context("missing dashboard address")?;
    let mut lines = vec![format!("Private dashboard  {url}")];
    if value["connected"] != true {
        lines.push("Control channel disconnected. Showing saved approvals only.".into());
    }
    let devices = value["devices"]
        .as_array()
        .context("missing device inventory")?;
    if devices.is_empty() {
        lines.push("No saved devices.".into());
    }
    let mut suspended = false;
    for device in devices {
        let node = device["node"].as_str().context("missing device")?;
        let state = if device["active"] == true {
            "approved"
        } else {
            suspended = true;
            "suspended"
        };
        lines.push(format!("  {node}  user {}  {state}", device["user"]));
    }
    if suspended {
        lines.push(
            "With the control channel connected, run parcela ui --revoke NODE to finish removal."
                .into(),
        );
    }
    if let Some(history) = value["history"].as_array().filter(|h| !h.is_empty()) {
        lines.push("Recent decisions (UTC)".into());
        for event in history.iter().rev() {
            let timestamp = event["at_unix"].as_i64().context("missing decision time")?;
            let time = time::OffsetDateTime::from_unix_timestamp(timestamp)?;
            let node = event["node"].as_str().context("missing device")?;
            let decision = match event["decision"].as_str() {
                Some("owner_suspended") => "owner requested revocation",
                Some("identity_lost") => "peer identity lost",
                Some("edge_suspended") => "approval suspended by the edge",
                Some("removed") => "credential removed",
                _ => bail!("unknown control device decision"),
            };
            lines.push(format!(
                "  {} {:02}:{:02}:{:02}  {node}  user {}  {decision}",
                time.date(),
                time.hour(),
                time.minute(),
                time.second(),
                event["user"]
            ));
        }
    }
    Ok(lines.join("\n"))
}

fn output(value: Value, json: bool) -> Result<()> {
    if !json {
        if let Some(text) = value.as_str() {
            return emit(text);
        }
        if let Some(items) = value["worktrees"].as_array() {
            if let Some(warning) = value["warning"].as_str() {
                emit(warning)?;
            }
            for item in items {
                let name = item["git"]
                    .as_object()
                    .and_then(|_| crate::project::discovery::git_label(item))
                    .or_else(|| item["jj_workspace"].as_str().map(str::to_owned))
                    .or_else(|| item["name"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                let path = item["path"].as_str().unwrap_or_default();
                let state = item["state"].as_str().unwrap_or_default();
                let next = item["next"].as_str().unwrap_or_default();
                let active = if item["active"] == true {
                    " · active"
                } else {
                    ""
                };
                emit(&format!(
                    "{}  {state}{active}  {}\n  {next}",
                    name.escape_debug(),
                    path.escape_debug()
                ))?;
            }
            return Ok(());
        }
        if let Some(path) = value["path"].as_str()
            && value.get("vcs").is_some()
            && value.get("root").is_some()
        {
            let id = value["workspace"]
                .as_str()
                .context("missing workspace ID")?;
            let next = value["next"]
                .as_str()
                .context("missing checkout guidance")?;
            return emit(&format!(
                "Created {}\n  Workspace {id}\n{next}",
                path.escape_debug()
            ));
        }
        if value.get("workspace").is_some() || value.is_array() {
            return emit(&summary(&value));
        }
        if let Some(url) = value["launch"].as_str() {
            return emit(url);
        }
        if value["plan"].is_object() && value["written"] == false {
            return emit(&checkout::plan::summary(&value));
        }
        if let Some(yaml) = value["yaml"].as_str() {
            emit(yaml)?;
            if value["written"] == false {
                return emit(
                    "Preview only. Review the command, then use parcela init --write --command '…'. Use --prompt for setup guidance.",
                );
            }
            return emit(&format!(
                "Saved {}. Review with parcela init. Start with parcela up.",
                value["path"]
                    .as_str()
                    .unwrap_or("parcela.yaml")
                    .escape_debug()
            ));
        }
    }
    emit(&serde_json::to_string_pretty(&value)?)
}

fn doctor(json: bool) -> Result<()> {
    policy::require_installed_executable()?;
    let policy = policy::Machine::load().map_err(|_| {
        anyhow::anyhow!(
            "machine_policy_invalid: ask the administrator to check the installation and policy"
        )
    })?;
    let account = policy.account(ipc::uid())?;
    let diagnosis = service(account::diagnose(&policy, account))?;
    if json {
        output(diagnosis, true)
    } else {
        emit(&doctor_summary(&diagnosis))
    }
}

fn doctor_summary(report: &Value) -> String {
    let field = |key: &str| report[key].as_str().unwrap_or("unknown");
    let role = |key: &str, version: &str| {
        let state = field(key).replace('_', " ");
        match report[version].as_str() {
            Some(v) => format!("{state} · {v}"),
            None => state,
        }
    };
    let usage = |key: &str| {
        report["usage"][key]
            .as_u64()
            .map_or("?".into(), |n| n.to_string())
    };
    let listener = |key: &str| match report["listeners"][key].as_str() {
        Some("verified") => "TLS verified",
        Some("tcp_reachable") => "TCP only",
        Some("tls_failed") => "TLS failed",
        Some("unavailable") => "unavailable",
        _ => "unknown",
    };
    let expires = |seconds: &Value| {
        seconds
            .as_i64()
            .and_then(|t| time::OffsetDateTime::from_unix_timestamp(t).ok())
            .map_or(String::new(), |date| {
                format!(" · expires {} UTC", date.date())
            })
    };
    let trust = &report["trust"];
    let trusted = match trust["system_trusted"].as_bool() {
        Some(true) => "trusted by the system",
        Some(false) => "not in system trust",
        None => "system trust unknown",
    };
    let mut lines = vec![
        format!(
            "{} · {} · Parcela {} · protocol {}",
            if report["ready"] == true {
                "Ready"
            } else {
                "Needs attention"
            },
            field("account"),
            field("cli_version"),
            report["protocol"]
        ),
        format!("Edge      {}", role("edge", "edge_version")),
        format!(
            "HTTPS     :{} · 127.0.0.1 {} · [::1] {}",
            report["https_port"],
            listener("ipv4"),
            listener("ipv6")
        ),
        format!(
            "Issuer    {}{}",
            role("issuer", "issuer_version"),
            expires(&report["issuer_expires_at"])
        ),
        format!(
            "Agent     {}{}",
            role("agent", "agent_version"),
            if report["headless"] == true {
                " · starts at boot"
            } else {
                ""
            }
        ),
        format!(
            "Policy    revision {} · {}/{} runs · {}/{} names · {}/{} app streams · {}/{} dashboard streams",
            report["revision"],
            usage("runs"),
            report["max_runs"],
            usage("names"),
            report["max_names"],
            usage("streams"),
            report["streams"],
            usage("control_streams"),
            report["control_streams"]
        ),
        format!("Root CA   {trusted}{}", expires(&trust["expires_at"])),
        format!(
            "SHA-256   {}",
            trust["sha256"].as_str().unwrap_or("unavailable")
        ),
    ];
    let settings = &report["account_settings"];
    if settings["status"] == "configured" {
        lines.push(format!(
            "Account   up to {} active runs · new checkout data in {}",
            settings["max_runs"],
            if settings["data_location"] == "home" {
                "your home directory"
            } else {
                "installation state"
            }
        ));
    }
    if let Some(limit) = settings["personal_limit"].as_u64() {
        lines.push(format!(
            "Reserved  {} / {limit} personal slots including pending and closing runs",
            settings["reserved_runs"]
                .as_u64()
                .map_or_else(|| "unknown".into(), |n| n.to_string())
        ));
    }
    if let Some(withdrawals) = report["private_withdrawals"].as_object() {
        for (name, reason) in withdrawals {
            lines.push(format!(
                "  {name}  {}",
                reason.as_str().unwrap_or("unknown")
            ));
        }
    }
    if let Some(warnings) = report["warnings"].as_array() {
        lines.extend(warnings.iter().filter_map(Value::as_str).map(String::from));
    }
    if let Some(link) = report["lan"].as_object() {
        lines.push(format!(
            "Private LAN sharing available on {} ({}). Approve each visitor in parcela ui.",
            link["interface"].as_str().unwrap_or("unknown"),
            link["address"].as_str().unwrap_or("unknown")
        ));
    }
    if let Some(host) = report["review_inbox"]["host"].as_str() {
        lines.push(format!(
            "Private PR inbox  https://{host}/ · sign in with GitHub from an assigned device"
        ));
    }
    if let Some(names) = report["tailnet_apps"].as_str() {
        lines.push(format!(
            "Private apps  {names} · share a running service with parcela share tailnet"
        ));
    }
    if let Some(remote) = report["remote_dashboard"].as_object() {
        if let Some(url) = remote["url"].as_str() {
            lines.push(format!(
                "Private dashboard  {url} · approve a device with parcela ui --pair"
            ));
        } else {
            let problem = match remote["reason"].as_str() {
                Some("private_agent_unavailable") => {
                    "the account agent has not connected. Check the boot service and credential store."
                }
                Some("certificate_unavailable") => {
                    "the device certificate is unavailable. Check HTTPS approval and issuance."
                }
                _ => {
                    "the private device is unavailable. Check the edge, its enrolled identity and network access."
                }
            };
            lines.push(format!("Private dashboard unavailable · {problem}"));
        }
    } else if report["lan"].is_null() && report["tailnet_apps"].is_null() {
        lines.push("Local only. Sharing, remote dashboards and review guests are disabled.".into());
    }
    if trust["system_trusted"] == false && trust["valid"] == true {
        lines.push("Use parcela trust --export for a client CA file or parcela trust to approve system trust.".into());
    }
    lines.push(field("next").to_owned());
    lines.join("\n")
}

fn run(cli: Cli) -> Result<()> {
    let json = cli.json;
    let command = cli.command.unwrap_or(Command::Status {
        wait: false,
        worktrees: false,
    });
    let directory = || -> Result<PathBuf> {
        match cli.directory.as_ref() {
            Some(dir) => Ok(dir.canonicalize()?),
            None => Ok(std::env::current_dir()?),
        }
    };
    let target = || -> Result<Option<Target>> {
        if let Some(id) = cli.workspace {
            return Ok(Some(Target::Id(id)));
        }
        Ok(native_project_root(&directory()?)?.map(Target::Path))
    };
    let selected = || target()?.context("no parcela.yaml here, run parcela init or select -w ID");
    let action = match command {
        Command::Install(args) => return output(install::install(args)?, json),
        Command::Uninstall(args) => return output(install::uninstall(args)?, json),
        Command::Trust(args) => return output(trust::trust(args)?, json),
        Command::TrustAdmin(args) => return output(trust::apply_trust(args)?, json),
        Command::Doctor => return doctor(json),
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        Command::EnrollTailnet { name } => return install::enroll_tailnet_worker(&name),
        Command::Edge => return service(edge::run()),
        Command::Issuer => return service(edge::issuer()),
        #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
        Command::Review => return service(super::review::run()),
        Command::Agent { boot } => return service(account::run(boot)),
        Command::Owner {
            workspace_id,
            run,
            recover,
        } => return account::owner::run(workspace_id, run, recover),
        Command::Init(args) => {
            ensure!(cli.workspace.is_none(), "init takes a checkout directory");
            if args.inputs {
                policy::require_installed_executable()?;
                let Target::Path(source) = selected()? else {
                    bail!("init --inputs takes a checkout directory");
                };
                let path = account::input_file(&ipc::account()?, &source)?;
                if !json {
                    return emit(path.to_str().context("non-UTF-8 input path")?);
                }
                return output(json!({"environment_file":path}), true);
            }
            return output(checkout::init(&directory()?, args)?, json);
        }
        Command::Create(args) => {
            ensure!(cli.workspace.is_none(), "create takes a checkout directory");
            policy::require_installed_executable()?;
            let account = ipc::account()?;
            return output(account::create(&account, &directory()?, args)?, json);
        }
        Command::Reconnect { path } => {
            let id = cli.workspace.context("use parcela -w ID reconnect PATH")?;
            policy::require_installed_executable()?;
            return output(account::reconnect(&ipc::account()?, id, &path)?, json);
        }
        Command::Up => {
            let target = selected()?;
            let tools = account::TerminalTools::capture(&target);
            UserCommand::Up(target, tools)
        }
        Command::Down {
            if_run,
            confirm_previous_stop,
        } => {
            if confirm_previous_stop {
                UserCommand::ConfirmPreviousStop(selected()?, if_run.context("missing --if-run")?)
            } else {
                UserCommand::Down(selected()?, if_run)
            }
        }
        Command::Status {
            worktrees: true, ..
        } => {
            policy::require_installed_executable()?;
            let target = match cli.workspace {
                Some(id) => Target::Id(id),
                None => Target::Path(directory()?),
            };
            return output(checkout::worktrees(&ipc::account()?, target)?, json);
        }
        Command::Status { wait, .. } => UserCommand::Status(target()?, wait),
        Command::Logs { service, lines } => UserCommand::Logs(selected()?, service, lines),
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        Command::Ui { pair: true, .. } => {
            ensure!(!json, "pairing requires an interactive owner terminal");
            return service(account::pair());
        }
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        Command::Ui { devices: true, .. } => UserCommand::Devices(None),
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        Command::Ui {
            revoke: Some(node), ..
        } => UserCommand::Devices(Some(node)),
        Command::Ui { .. } => UserCommand::Ui,
        Command::Share {
            audience,
            service: name,
        } => {
            #[cfg(not(all(target_os = "linux", feature = "native-tailnet")))]
            if audience == Audience::Tailnet {
                bail!("tailnet_unavailable: this build has no embedded device")
            }
            let machine = policy::Machine::load()?;
            let account = machine.account(ipc::uid())?;
            if audience == Audience::Lan {
                ensure!(
                    account.allow_lan && machine.lan.is_some(),
                    "lan_not_permitted: ask the administrator to enable LAN sharing for this account"
                );
            }
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            if audience == Audience::Tailnet {
                ensure!(
                    machine
                        .tailnet
                        .as_ref()
                        .is_some_and(|t| t.apps.contains(&account.id)),
                    "tailnet_not_permitted: ask the administrator to enable private app sharing for this account"
                );
            }
            let target = selected()?;
            let current = service(account::call(UserCommand::Status(
                Some(target.clone()),
                false,
            )))?;
            ensure!(
                current["active"] == true && current["ready"] == true,
                "service_not_ready"
            );
            let run = serde_json::from_value(current["run"].clone())?;
            UserCommand::Share(
                target,
                run,
                select_http(
                    &current,
                    name,
                    !json && std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
                    audience,
                )?,
                audience,
            )
        }
        Command::Unshare { if_run, grant } => match grant {
            Some(grant) => UserCommand::UnshareGrant {
                target: selected()?,
                run: if_run.context("--grant requires --if-run")?,
                grant,
            },
            None => UserCommand::Unshare(selected()?, if_run),
        },
    };
    let logs = matches!(action, UserCommand::Logs(..));
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    let devices = matches!(action, UserCommand::Devices(_));
    let value = service(account::call(action))?;
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    if devices && !json {
        return emit(&device_summary(&value)?);
    }
    if logs && !json {
        if let Some(services) = value.as_object() {
            for (service, lines) in services {
                if let Some(lines) = lines.as_array() {
                    for line in lines {
                        emit(&format!("{service}  {}", line.as_str().unwrap_or_default()))?;
                    }
                }
            }
        }
        return Ok(());
    }
    output(value, json)
}

fn error_report(error: &anyhow::Error) -> Value {
    let mut report = json!({"error":format!("{error:#}")});
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(active) = error.downcast_ref::<install::ActiveRuns>() {
        report["blocking_accounts"] = json!(active.logins);
        report["unknown_active_accounts"] = json!(active.unknown);
        if let Some(preview) = &active.preview {
            report["preview"] = preview.clone();
        }
    }
    report
}

pub fn main() {
    let cli = Cli::parse();
    let structured = cli.json;
    if let Err(error) = run(cli) {
        if structured {
            eprintln!("{}", error_report(&error));
        } else {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(preview) = error
                .downcast_ref::<install::ActiveRuns>()
                .and_then(|active| active.preview.as_ref())
            {
                eprintln!("{preview:#}");
            }
            eprintln!("parcela: {error:#}");
        }
        std::process::exit(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirming_a_previous_stop_requires_an_exact_run() {
        assert!(Cli::try_parse_from(["parcela", "down", "--confirm-previous-stop"]).is_err());
        let run = Uuid::new_v4().to_string();
        assert!(
            Cli::try_parse_from([
                "parcela",
                "down",
                "--if-run",
                &run,
                "--confirm-previous-stop"
            ])
            .is_ok()
        );
    }

    #[test]
    fn device_commands_require_the_installed_transport() {
        let enabled = cfg!(all(target_os = "linux", feature = "native-tailnet"));
        for args in [
            &["install", "--enroll-tailnet"][..],
            &["install", "--enroll-tailnet", "--plan"],
            &["uninstall", "--confirm-removed-device", "test-device"],
            &["__enroll-tailnet", "test-device"],
            &["ui", "--pair"],
            &["ui", "--devices"],
            &["ui", "--revoke", "test-node"],
        ] {
            let parsed =
                Cli::try_parse_from(std::iter::once("parcela").chain(args.iter().copied()));
            assert_eq!(parsed.is_ok(), enabled, "{args:?}");
        }
        for option in [
            "--policy=/policy",
            "--account=alice",
            "--rotate-intermediate",
            "--port=3444",
            "--auth-key=forbidden",
        ] {
            assert!(
                Cli::try_parse_from(["parcela", "install", "--enroll-tailnet", option]).is_err(),
                "{option}"
            );
        }
    }

    #[cfg(not(all(target_os = "linux", feature = "native-tailnet")))]
    #[test]
    fn private_sharing_fails_before_machine_access_without_a_transport() {
        let cli = Cli::try_parse_from(["parcela", "share", "tailnet", "web"]).unwrap();
        let err = run(cli).unwrap_err();
        assert!(
            err.to_string().starts_with("tailnet_unavailable:"),
            "{err:#}"
        );
    }

    #[test]
    fn unshare_requires_an_exact_run_only_for_a_grant() {
        let id = Uuid::new_v4().to_string();
        let run = Uuid::new_v4().to_string();
        assert!(Cli::try_parse_from(["parcela", "unshare"]).is_ok());
        assert!(Cli::try_parse_from(["parcela", "unshare", "--if-run", &run]).is_ok());
        assert!(Cli::try_parse_from(["parcela", "unshare", "--grant", &id]).is_err());
        for bad in ["", "web", "all", &id[..8]] {
            assert!(
                Cli::try_parse_from(["parcela", "unshare", "--if-run", &run, "--grant", bad])
                    .is_err()
            );
        }
    }

    #[test]
    fn withdrawal_advice_never_ends_a_sibling_grant_or_a_later_run() {
        let workspace = Uuid::new_v4();
        let run = Uuid::new_v4();
        let web = Uuid::new_v4();
        let api = Uuid::new_v4();
        for state in [
            "drain_pending",
            "mdns_withdrawal_pending",
            "tailnet_withdrawal_pending",
        ] {
            let text = summary(&json!({
                "workspace":workspace,"run":run,
                "shares":[
                    {"service":"web","state":"published","run":run,"id":web},
                    {"service":"api","state":state,"run":run,"id":api}
                ]
            }));
            assert!(text.contains("web") && text.contains(state));
            assert!(text.contains(&format!("parcela -w {workspace} status")));
            assert!(text.contains("Manage access") && text.contains("Clear notice"));
            let mut commands = text.lines().filter(|line| line.contains("unshare"));
            for expected in [web, api] {
                let cli = Cli::try_parse_from(commands.next().unwrap().split_whitespace()).unwrap();
                assert_eq!(cli.workspace, Some(workspace));
                assert!(matches!(
                    cli.command,
                    Some(Command::Unshare { if_run: Some(r), grant: Some(g) })
                        if (r, g) == (run, expected)
                ));
            }
            assert!(commands.next().is_none());
        }
        let incomplete = json!({"workspace":workspace, "run":run, "shares":[{"service":"web"}]});
        assert!(!summary(&incomplete).contains("unshare"));
    }

    #[test]
    fn operator_share_reports_certificate_expiry_separately_from_grant_expiry() {
        let mut report = json!({"shares":[
            {"service":"web", "state":"published", "expires_at":1800000000,
             "certificate":{"state":"renewal_pending","expires_at":1900000000}},
            {"service":"api", "state":"private_dns_unavailable"}
        ]});
        let text = summary(&report);
        assert!(text.contains("published") && text.contains("Renewal pending"));
        assert!(text.contains("App certificate expires 2030-03-17 17:46:40 UTC"));
        assert!(text.contains("resolves only to the embedded device"));
        report["shares"][0]["certificate"]["state"] = json!("ready");
        let repaired = summary(&report);
        assert!(
            repaired.contains("App certificate expires") && !repaired.contains("Renewal pending")
        );
    }

    #[test]
    fn status_summary_includes_waiting_services() {
        let pending = "web: readiness check returned HTTP 403 (expected 2xx)";
        let value = json!({"state":"starting", "waiting":[pending]});
        assert!(summary(&value).lines().any(|row| row.trim() == pending));
    }

    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    #[test]
    fn device_history_distinguishes_pending_removal_from_completion() -> Result<()> {
        let listing = device_summary(&json!({
            "dashboard":"https://tower.example.ts.net/", "connected":false,
            "devices":[{"node":"mobile","user":12,"active":false},{"node":"desktop","user":12,"active":true}],
            "history":[
                {"at_unix":1,"node":"laptop","user":12,"decision":"identity_lost"},
                {"at_unix":2,"node":"laptop","user":12,"decision":"removed"},
                {"at_unix":3,"node":"mobile","user":12,"decision":"owner_suspended"}
            ]
        }))?;
        assert!(listing.contains("Control channel disconnected"));
        assert!(listing.contains("mobile  user 12  suspended"));
        assert!(listing.contains("desktop  user 12  approved"));
        assert!(listing.contains("1970-01-01 00:00:03"));
        assert!(
            listing.find("credential removed").unwrap()
                < listing.find("peer identity lost").unwrap()
        );
        let pending = device_summary(
            &json!({"suspended":"mobile","pending":true,"next":"parcela ui --revoke mobile"}),
        )?;
        assert!(pending.contains("pending") && pending.contains("--revoke mobile"));
        assert!(!pending.contains("Revoked"));
        assert_eq!(
            device_summary(&json!({"revoked":"mobile"}))?,
            "Revoked control device mobile."
        );
        Ok(())
    }

    #[test]
    fn service_selection_keeps_the_requested_audience() {
        let status = json!({"endpoints":[
             {"route":"published","service":"web"},
             {"route":"published","service":"admin"},
             {"route":"down","service":"old"}]});
        for (audience, name) in [(Audience::Lan, "lan"), (Audience::Tailnet, "tailnet")] {
            let one = json!({"endpoints":[{"route":"published","service":"web"}]});
            assert_eq!(select_http(&one, None, true, audience).unwrap(), "web");
            assert!(
                select_http(&one, None, false, audience)
                    .unwrap_err()
                    .to_string()
                    .contains(&format!("share {name} SERVICE (web)"))
            );
            let pick = |service| select_http(&status, service, false, audience);
            assert!(
                pick(None)
                    .unwrap_err()
                    .to_string()
                    .contains(&format!("share {name} SERVICE (web, admin)"))
            );
            assert!(pick(Some("old".into())).is_err());
            assert_eq!(pick(Some("web".into())).unwrap(), "web");
        }
    }

    #[test]
    fn discovery_is_not_a_wait_and_reconnect_always_names_an_id_and_a_path() {
        let id = Uuid::new_v4().to_string();
        let parse = |args: &[&str]| {
            Cli::try_parse_from(std::iter::once("parcela").chain(args.iter().copied()))
        };
        assert!(parse(&["-C", "shop", "status", "--worktrees"]).is_ok());
        assert!(parse(&["-w", &id, "status", "--worktrees"]).is_ok());
        assert!(parse(&["status", "--wait", "--worktrees"]).is_err());
        assert!(parse(&["-w", &id, "reconnect", "shop"]).is_ok());
        assert!(parse(&["-w", &id, "reconnect"]).is_err());
        assert!(parse(&["-C", "shop", "-w", &id, "reconnect", "."]).is_err());
        assert!(
            run(parse(&["reconnect", "."]).unwrap())
                .unwrap_err()
                .to_string()
                .contains("-w ID")
        );
    }
}
