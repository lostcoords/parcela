//! The release candidate is a separate build, with one HTTPS implementation.
//! Administrative commands run before any account or project discovery.
use super::{
    account::{self, Command as UserCommand, Target},
    checkout, edge, install, ipc, policy, trust,
};
use crate::{ingress::issuer::Anchor, project::config};
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};
use std::{
    io::Write,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Parser)]
#[command(name="parcela",version=concat!(env!("CARGO_PKG_VERSION"),"-native.1"),about="Run each checkout on its own local HTTPS origin")]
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

#[derive(Clone, Copy, ValueEnum)]
enum Audience {
    Lan,
    Tailnet,
}

#[derive(Subcommand)]
enum Command {
    /// Preview a project configuration or save it with --write.
    Init(checkout::Init),
    /// Create a sibling Git worktree or jj workspace without starting it.
    Create(checkout::Create),
    /// Start locally and wait for verified application readiness.
    Up,
    /// Stop this run and preserve its source and data.
    Down {
        /// Refuse to stop a different or later run.
        #[arg(long, value_name = "ID")]
        if_run: Option<Uuid>,
    },
    /// Show the selected workspace, or all workspaces outside a project.
    Status {
        /// Wait for the observed run to be ready or end.
        #[arg(long)]
        wait: bool,
    },
    /// Show recent service and setup output.
    Logs {
        service: Option<String>,
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: usize,
    },
    /// Print a short-lived one-use link to the account dashboard.
    Ui,
    /// Inspect the installation and account without starting anything.
    Doctor,
    /// Request private browser access (unavailable in the local candidate).
    Share {
        #[arg(value_enum)]
        audience: Audience,
        service: Option<String>,
    },
    /// End an active grant for this run.
    Unshare {
        #[arg(long, value_name = "ID")]
        if_run: Option<Uuid>,
    },
    /// Provision the installation and enroll accounts as administrator.
    Install(install::Install),
    /// Remove the machine services and retain account data.
    Uninstall(install::Uninstall),
    /// Inspect the installation CA or approve trust at a system password prompt.
    Trust(trust::Trust),
    #[command(name = "_trust", hide = true)]
    TrustAdmin(trust::TrustAdmin),
    #[command(name = "__edge", hide = true)]
    Edge,
    #[command(name = "__issuer", hide = true)]
    Issuer,
    #[command(name = "__agent", hide = true)]
    Agent,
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

fn summary(value: &Value) -> String {
    if let Some(items) = value.as_array() {
        if items.is_empty() {
            return "No registered workspaces. Run parcela up in a checkout.".into();
        }
        return items.iter().map(summary).collect::<Vec<_>>().join("\n");
    }
    let field = |k: &str| value[k].as_str().unwrap_or("");
    let mut lines = vec![format!(
        "{}  {}  {}",
        field("name"),
        field("state"),
        field("path")
    )];
    if !field("reason").is_empty() {
        lines.push(format!("  {}", field("reason")));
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
    lines.push(format!("  {}  ·  {}", field("workspace"), field("next")));
    lines.join("\n")
}

fn output(value: Value, json: bool) -> Result<()> {
    if !json {
        if let Some(text) = value.as_str() {
            return emit(text);
        }
        if value.get("workspace").is_some() || value.is_array() {
            return emit(&summary(&value));
        }
        if let Some(url) = value["launch"].as_str() {
            return emit(url);
        }
        if let Some(yaml) = value["yaml"].as_str() {
            emit(yaml)?;
            if value["written"] == false {
                return emit(
                    "Preview only. Review the command, then use parcela init --write --command '…'. Use --prompt for setup guidance.",
                );
            }
            return emit(&format!(
                "Saved {}. Start with parcela up.",
                value["path"].as_str().unwrap_or("parcela.yaml")
            ));
        }
        if let Some(path) = value["path"].as_str()
            && value.get("vcs").is_some()
        {
            return emit(&format!("Created {path}\nRun parcela -C {path:?} up"));
        }
    }
    emit(&serde_json::to_string_pretty(&value)?)
}

fn doctor() -> Result<Value> {
    policy::require_installed_executable()?;
    let policy = policy::Machine::load()?;
    let account = policy.account(ipc::uid())?;
    account.proof()?;
    let root = Anchor::read(Path::new(policy::ANCHOR), 0)?;
    let (edge, agent) = service(async { Ok(account::diagnose(&policy, account).await) })?;
    Ok(
        json!({"schema":1,"version":env!("CARGO_PKG_VERSION"),"protocol":ipc::VERSION,"account":account.alias,
        "enrollment":account.id,"revision":policy.revision,"https_port":policy.local.port,
        "edge":edge,"agent":agent,
        "trust":{"certificate":policy::ANCHOR,"sha256":root.fingerprint(),"expires_at":root.expires_at(),"system_trusted":trust::trusted(&root.fingerprint()).ok()},
        "next":if edge!="reachable"{"Ask the administrator to reconcile the installation."}else if agent=="unresponsive"{"Agent did not answer. Check the enrolled account before retrying."}else{"Run parcela up in a checkout."},
        "capabilities":{"sharing":false,"remote_dashboard":false,"review_guests":false}}),
    )
}

fn run(cli: Cli) -> Result<()> {
    let json = cli.json;
    let command = cli.command.unwrap_or(Command::Status { wait: false });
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
        Ok(config::find_manifest_root(&directory()?)?.map(Target::Path))
    };
    let selected = || target()?.context("no parcela.yaml here, run parcela init or select -w ID");
    let action = match command {
        Command::Install(args) => return output(install::install(args)?, json),
        Command::Uninstall(args) => return output(install::uninstall(args)?, json),
        Command::Trust(args) => return output(trust::trust(args)?, json),
        Command::TrustAdmin(args) => return output(trust::apply_trust(args)?, json),
        Command::Doctor => return output(doctor()?, json),
        Command::Edge => return service(edge::run()),
        Command::Issuer => return service(edge::issuer()),
        Command::Agent => return service(account::run()),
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
            let created = checkout::create(&directory()?, args)?;
            account::register(
                &account,
                Path::new(created["path"].as_str().context("missing new path")?),
                created["name"].as_str(),
            )?;
            return output(created, json);
        }
        Command::Up => UserCommand::Up(selected()?),
        Command::Down { if_run } => UserCommand::Down(selected()?, if_run),
        Command::Status { wait } => UserCommand::Status(target()?, wait),
        Command::Logs { service, lines } => UserCommand::Logs(selected()?, service, lines),
        Command::Ui => UserCommand::Ui,
        Command::Share { .. } => {
            bail!("sharing_unavailable: this installation supports local HTTPS only")
        }
        Command::Unshare { if_run } => {
            let current = service(account::call(UserCommand::Status(Some(selected()?), false)))?;
            ensure!(
                if_run.is_none_or(|id| current["run"] == json!(id)),
                "run_changed"
            );
            return output(json!({"changed":false,"shares":[]}), json);
        }
    };
    let logs = matches!(action, UserCommand::Logs(..));
    let value = service(account::call(action))?;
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

pub fn main() {
    let cli = Cli::parse();
    let structured = cli.json;
    if let Err(error) = run(cli) {
        if structured {
            eprintln!("{}", json!({"error":format!("{error:#}")}));
        } else {
            eprintln!("parcela: {error:#}");
        }
        std::process::exit(1)
    }
}
