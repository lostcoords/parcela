//! Parcela command dispatch.
//! Administrative commands run before any account or project discovery.
mod access;
mod admin;
mod doctor;
mod project;
mod status;
mod view;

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
    path::{Path, PathBuf},
};
use uuid::Uuid;
pub(super) use view::{View, safe};

#[derive(Parser)]
#[command(
    name = "parcela",
    version = ipc::RELEASE,
    styles = crate::paint::HELP_STYLES,
    max_term_width = 100,
    about = "Run each checkout at its own local HTTPS address",
    after_help = "Without a command, parcela shows status.\n\nFirst run\n  parcela init          Review the checkout and commands\n  parcela up            Start with this terminal's tools\n  parcela ui            Get your dashboard link")]
struct Cli {
    /// Select a checkout by directory.
    #[arg(
        short = 'C',
        global = true,
        help_heading = "Global options",
        value_name = "PATH",
        conflicts_with = "workspace"
    )]
    directory: Option<PathBuf>,
    /// Select a registered workspace, even after its checkout moved.
    #[arg(
        short = 'w',
        long,
        global = true,
        help_heading = "Global options",
        value_name = "ID"
    )]
    workspace: Option<Uuid>,
    /// Print structured results for automation.
    #[arg(long, global = true, help_heading = "Global options")]
    json: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Review the current project or preview a new parcela.yaml.
    Init(checkout::Init),
    /// Create a sibling Git worktree or jj workspace without starting it.
    ///
    /// Git uses the current commit. The jj command can record pending edits.
    /// Use New workspace in the dashboard for the last recorded jj revision.
    Create(checkout::Create),
    /// Reconnect a stopped workspace (-w ID) after moving its checkout.
    Reconnect {
        /// Physical path to the moved directory containing parcela.yaml.
        path: PathBuf,
    },
    /// Start locally and wait for the app and HTTPS routes.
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
    /// Show the selected workspace. Without -C or -w, list all workspaces outside a checkout.
    Status {
        /// Show full paths, workspace and run IDs, and commands for the selected run.
        #[arg(short = 'v', long)]
        verbose: bool,
        /// Wait for fresh readiness and route confirmation for this run.
        #[arg(long)]
        wait: bool,
        /// List this repository's checkouts without starting or registering anything.
        #[arg(long, conflicts_with = "wait")]
        worktrees: bool,
    },
    /// Show recent service and hook output.
    ///
    /// For older pages and live updates, choose Logs beside a service in the
    /// dashboard. Starting a new run clears the previous logs.
    Logs {
        /// A service name or hooks_teardown for a final hook.
        service: Option<String>,
        /// Show up to this many recent lines per service (maximum 1000).
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: usize,
    },
    /// Get the dashboard address for your account.
    ///
    /// Local sign-in links work only on the host running Parcela. Redirecting
    /// output locally or using --json creates a one-use local link. Keep it private.
    #[cfg_attr(
        all(target_os = "linux", feature = "native-tailnet"),
        command(
            after_help = "With private access enabled, ssh HOST parcela ui prints only the verified Tailscale address.\n\nRun ssh -t HOST parcela ui and type p to pair a browser or l for a local link. Run ssh -t HOST parcela ui --pair to get a one-use link and pairing code. Approve your browser once, then open the bookmark in that profile."
        )
    )]
    #[cfg_attr(
        not(all(target_os = "linux", feature = "native-tailnet")),
        command(
            after_help = "This build supports local dashboards only. Opening a .localhost link on another computer points to that computer."
        )
    )]
    Ui {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        /// Pair a browser with the private dashboard in this terminal.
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
    /// Share one live HTTP service. Approve each visitor separately.
    Share {
        /// Choose an enabled LAN or Tailscale network. Check parcela doctor first.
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
    /// Inspect the local CA or approve system trust.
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

fn workers(count: usize) -> tokio::runtime::Builder {
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    builder
        .worker_threads(count)
        .max_blocking_threads(32)
        .enable_all();
    builder
}

fn service<T>(future: impl Future<Output = Result<T>>) -> Result<T> {
    workers(4).build()?.block_on(future)
}

/// Only the edge and user service are in the synchronous request path.
/// Keep the issuer, run supervisors and CLI on their normal schedules.
pub(super) fn request_runtime(count: usize) -> std::io::Result<tokio::runtime::Runtime> {
    let mut builder = workers(count);
    #[cfg(target_os = "macos")]
    builder.on_thread_start(|| {
        unsafe extern "C" {
            fn parcela_request_worker();
        }
        // SAFETY: the SDK adapter takes no arguments and affects this worker only.
        unsafe { parcela_request_worker() };
    });
    builder.build()
}

fn emit(text: &str) -> Result<()> {
    let mut output = std::io::stdout().lock();
    output.write_all(text.as_bytes())?;
    if !text.ends_with('\n') {
        output.write_all(b"\n")?;
    }
    Ok(())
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
    let view = View::stderr();
    eprintln!("{}", view.title(&format!("Share on {network}")));
    eprintln!("  Available services  {}", view.accent(&safe(&choices)));
    eprint!("Service name  ");
    std::io::stderr().flush()?;
    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    ensure!(names.contains(&input.trim()), "no service selected");
    Ok(input.trim().to_owned())
}

fn structured(value: &Value) -> Result<()> {
    emit(&serde_json::to_string_pretty(value)?)
}

fn present(value: Value, json: bool, render: impl FnOnce(View, &Value) -> String) -> Result<()> {
    if json {
        return structured(&value);
    }
    let text = render(View::stdout(), &value);
    if text.is_empty() {
        return Ok(());
    }
    emit(&text)
}

// Existing scripts redirect the administrator's JSON receipts, including
// the plan recorded on stderr immediately before an actual change.
fn before_apply(plan: &Value, json: bool) -> Result<()> {
    let text = if json || !std::io::stderr().is_terminal() {
        serde_json::to_string_pretty(plan)?
    } else {
        admin::applying(View::stderr(), plan)
    };
    writeln!(std::io::stderr().lock(), "{text}")?;
    Ok(())
}

fn dashboard(json: bool) -> Result<()> {
    let ssh = std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some();
    let terminal = !json && std::io::stdout().is_terminal();
    let interactive = terminal && std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let bookmark_only = !json && ssh && !interactive;
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    let private = if terminal || bookmark_only {
        use access::Dashboard;
        let policy = machine_policy()?;
        let account = policy.account(ipc::uid())?;
        // Decide before requesting a local launch. Looking up a bookmark
        // must not create a ticket or begin a pairing window.
        if let Some(remote) = service(account::private_dashboard(&policy, account))? {
            if !terminal {
                return emit(access::private_url(&remote).with_context(|| {
                    format!(
                        "{} Run parcela doctor for details.",
                        access::problem(&remote)
                    )
                })?);
            }
            let ready = access::private_url(&remote).is_some();
            emit(&access::bookmark(View::stdout(), &remote, &account.login))?;
            if !interactive {
                ensure!(ready, "private dashboard unavailable, run parcela doctor");
                return Ok(());
            }
            let mut err = std::io::stderr().lock();
            write!(err, "{}", access::options(View::stderr(), ready))?;
            err.flush()?;
            drop(err);
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            match Dashboard::choose(&line, ready)? {
                Dashboard::Done => return Ok(()),
                Dashboard::Pair => return service(account::pair()),
                Dashboard::Local => true,
            }
        } else {
            false
        }
    } else {
        false
    };
    #[cfg(not(all(target_os = "linux", feature = "native-tailnet")))]
    let private = false;

    ensure!(
        !bookmark_only,
        "No private dashboard configured. Run parcela doctor to check access or parcela --json ui for a one-use link on the host."
    );
    let value = service(account::call(UserCommand::Ui))?;
    if json {
        return structured(&value);
    }
    if !terminal {
        return emit(
            value["launch"]
                .as_str()
                .context("missing local dashboard link")?,
        );
    }
    emit(&access::launch(View::stdout(), &value, ssh, private))
}

// Trust changes require a terminal, but stdout can be a
// redirected receipt. Inspection returns a literal PEM or path instead.
fn trust_receipt(value: &Value, json: bool, terminal: bool) -> bool {
    json || (!terminal && value.is_object())
}

fn machine_policy() -> Result<policy::Machine> {
    policy::require_installed_executable()?;
    policy::Machine::load().map_err(|_| {
        anyhow::anyhow!(
            "machine_policy_invalid: ask the administrator to check the installation and policy"
        )
    })
}

fn doctor(json: bool) -> Result<()> {
    let policy = machine_policy()?;
    let account = policy.account(ipc::uid())?;
    let diagnosis = service(account::diagnose(&policy, account))?;
    present(diagnosis, json, doctor::summary)
}

fn checkout_command(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\'', "'\\''");
    format!("parcela -C '{path}'")
}

// Connecting to an agent can start it and initialize its catalog. A first
// status check on an unregistered checkout should only inspect existing state.
fn check_registration(account: &policy::Account, source: &Path) -> Result<()> {
    if let Some(db) = account::catalog::Catalog::existing(account)? {
        if db.by_path(source)?.is_some() {
            return Ok(());
        }
        db.check_move(source)?;
    }
    let command = checkout_command(source);
    bail!(
        "not_started: checkout not registered. Review with {command} init, then run {command} up when ready."
    )
}

fn run(cli: Cli) -> Result<()> {
    let json = cli.json;
    let command = cli.command.unwrap_or(Command::Status {
        wait: false,
        verbose: false,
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
    let verbose = matches!(command, Command::Status { verbose: true, .. });
    let terminal = std::io::stdout().is_terminal();
    let action = match command {
        Command::Install(args) => {
            return present(
                install::install(args, |plan| before_apply(plan, json))?,
                json || !terminal,
                admin::install,
            );
        }
        Command::Uninstall(args) => {
            return present(
                install::uninstall(args, |plan| before_apply(plan, json))?,
                json || !terminal,
                admin::uninstall,
            );
        }
        Command::Trust(args) => {
            let result = trust::trust(args)?;
            let structured = trust_receipt(&result, json, terminal);
            return present(result, structured, admin::trust);
        }
        Command::TrustAdmin(args) => {
            return present(trust::apply_trust(args)?, json || !terminal, admin::trust);
        }
        Command::Doctor => return doctor(json),
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        Command::EnrollTailnet { name } => return install::enroll_tailnet_worker(&name),
        Command::Edge => return request_runtime(4)?.block_on(edge::run()),
        Command::Issuer => return service(edge::issuer()),
        #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
        Command::Review => return service(super::review::run()),
        Command::Agent { boot } => return request_runtime(4)?.block_on(account::run(boot)),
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
                return structured(&json!({"environment_file":path}));
            }
            return present(checkout::init(&directory()?, args)?, json, project::init);
        }
        Command::Create(args) => {
            ensure!(cli.workspace.is_none(), "create takes a checkout directory");
            policy::require_installed_executable()?;
            let account = ipc::account()?;
            return present(
                account::create(&account, &directory()?, args)?,
                json,
                project::created,
            );
        }
        Command::Reconnect { path } => {
            let id = cli.workspace.context("use parcela -w ID reconnect PATH")?;
            policy::require_installed_executable()?;
            return present(
                account::reconnect(&ipc::account()?, id, &path)?,
                json,
                project::reconnected,
            );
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
            return present(
                checkout::worktrees(&ipc::account()?, target)?,
                json,
                |view, value| status::worktrees(view, value, verbose),
            );
        }
        Command::Status { wait, .. } => {
            let target = target()?;
            if let Some(dir) = &cli.directory {
                let Some(Target::Path(source)) = &target else {
                    bail!(
                        "no parcela.yaml in this checkout. Preview one with {} init",
                        checkout_command(dir)
                    );
                };
                policy::require_installed_executable()?;
                check_registration(&ipc::account()?, source)?;
            }
            UserCommand::Status(target, wait)
        }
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
        Command::Ui { .. } => return dashboard(json),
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
    let withdrawal = match &action {
        UserCommand::Unshare(..) => Some("Sharing withdrawn for this run.".to_owned()),
        UserCommand::UnshareGrant { grant, .. } => Some(format!("Withdrew grant {grant}.")),
        _ => None,
    };
    if terminal && !json && std::io::stderr().is_terminal() {
        let progress = match &action {
            UserCommand::Up(..) => Some("Checking services and HTTPS routes…"),
            UserCommand::Down(..) => Some("Stopping this run…"),
            UserCommand::Status(_, true) => Some("Waiting for fresh readiness checks…"),
            UserCommand::Share(..) => Some("Checking the private route…"),
            _ if withdrawal.is_some() => Some("Withdrawing access…"),
            _ => None,
        };
        if let Some(message) = progress {
            eprintln!("{}", View::stderr().dim(message));
        }
    }
    let value = service(account::call(action))?;
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    if devices && !json {
        return emit(&access::devices(View::stdout(), &value)?);
    }
    present(value, json, |view, value| {
        if logs {
            project::logs(view, value, terminal)
        } else {
            status::result(view, value, verbose, withdrawal.as_deref())
        }
    })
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

fn human_error(view: View, error: &anyhow::Error) -> String {
    let label = view.bad("parcela:");
    if error
        .chain()
        .any(|e| e.to_string().starts_with("cannot read enrollment proof"))
        && error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
    {
        return format!(
            "{label} This session cannot read your enrollment proof.\n  Sign in again. Over SSH, reconnect outside any existing tmux session.\n  If access still fails, ask the administrator to check your enrollment."
        );
    }
    format!("{label} {}", safe(&format!("{error:#}")))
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
                if std::io::stderr().is_terminal() {
                    eprintln!("{}", admin::install(View::stderr(), preview));
                } else {
                    eprintln!("{preview:#}");
                }
            }
            eprintln!("{}", human_error(View::stderr(), &error));
        }
        #[cfg(target_os = "macos")]
        let code = super::startup::Startup::exit_code(&error);
        #[cfg(not(target_os = "macos"))]
        let code = 1;
        std::process::exit(code)
    }
}

#[cfg(test)]
pub(super) fn review_text(review: &Value) -> String {
    project::summary(
        View {
            width: 100,
            color: false,
        },
        review,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn summary(value: &Value) -> String {
        status::summary(
            View {
                width: 100,
                color: false,
            },
            value,
            false,
        )
    }
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    fn device_summary(value: &Value) -> Result<String> {
        access::devices(
            View {
                width: 100,
                color: false,
            },
            value,
        )
    }

    #[test]
    fn redirected_trust_receipts_stay_structured_except_for_literal_exports() {
        let changed = json!({"trusted":true,"changed":true});
        assert!(trust_receipt(&changed, false, false));
        assert!(!trust_receipt(&changed, false, true));
        for literal in [
            json!("/etc/parcela/root.crt"),
            json!("-----BEGIN CERTIFICATE-----\\n"),
        ] {
            assert!(!trust_receipt(&literal, false, false));
            assert!(!trust_receipt(&literal, false, true));
            assert!(trust_receipt(&literal, true, false));
        }
    }

    #[test]
    fn old_login_sessions_get_a_recovery_step_without_exposing_the_proof_path() {
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let error = anyhow::Error::from(denied)
            .context("open /host/accounts/private/proof")
            .context("cannot read enrollment proof; sign in again after enrollment");
        let text = human_error(
            View {
                width: 80,
                color: false,
            },
            &error,
        );
        assert!(text.contains("tmux") && !text.contains("/host/accounts"));
        assert!(
            error_report(&error)["error"]
                .as_str()
                .unwrap()
                .contains("/host/accounts")
        );
    }

    #[test]
    fn log_lines_are_safe_on_a_terminal_and_literal_in_a_pipe() {
        let value = json!({"web":["ok\\n", "\u{1b}[2J\r\u{202e}text"]});
        let view = View {
            width: 80,
            color: false,
        };
        let display = project::logs(view, &value, true);
        assert!(display.contains("web | ") && !display.contains(['\x1b', '\r', '\u{202e}']));
        assert_eq!(
            project::logs(view, &value, false),
            "web  ok\\n\nweb  \u{1b}[2J\r\u{202e}text\n"
        );
    }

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
        assert!(listing.lines().any(|line| line.split_whitespace().eq([
            "mobile",
            "12",
            "suspended"
        ])));
        assert!(
            listing
                .lines()
                .any(|line| line.split_whitespace().eq(["desktop", "12", "approved"]))
        );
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
    fn explicit_status_requires_a_manifest_before_contacting_the_agent() -> Result<()> {
        let root = tempfile::tempdir()?;
        std::fs::write(root.path().join("parcela.yaml"), "parent")?;
        let project = root.path().join("Sam's shop");
        std::fs::create_dir_all(project.join(".git"))?;
        let path = project.to_str().unwrap();
        for args in [
            &["parcela", "-C", path][..],
            &["parcela", "-C", path, "status", "--wait"],
            &["parcela", "--json", "status", "-C", path],
        ] {
            let error = run(Cli::try_parse_from(args)?).unwrap_err();
            let message = error_report(&error);
            let message = message["error"].as_str().unwrap();
            assert!(message.contains("no parcela.yaml") && message.contains("parcela -C "));
            assert!(message.ends_with("Sam'\\''s shop' init"), "{message}");
        }
        assert_eq!(std::fs::read_dir(project)?.count(), 1);
        Ok(())
    }

    #[test]
    fn status_guides_a_first_start_without_creating_or_changing_registrations() -> Result<()> {
        use account::catalog::Catalog;
        let root = tempfile::tempdir()?;
        let state = root.path().join("state");
        crate::state::private::directory(&state)?;
        let mut account = policy::tests::fixture().accounts.remove(0);
        account.fixture_state = Some(state.clone());
        let source = root.path().canonicalize()?.join("demo");
        std::fs::create_dir(&source)?;
        std::fs::write(
            source.join("parcela.yaml"),
            "version: 1\nproject: demo\nservices:\n  worker: {command: 'echo hello'}\n",
        )?;
        let check = || {
            let error = check_registration(&account, &source)
                .unwrap_err()
                .to_string();
            assert!(error.starts_with("not_started:"), "{error}");
            for command in ["init", "up"] {
                assert!(error.contains(&format!("parcela -C '{}' {command}", source.display())));
            }
        };
        check();
        assert_eq!(std::fs::read_dir(state)?.count(), 0);
        let mut db = Catalog::open(&account, true)?;
        check();
        assert!(db.by_path(&source)?.is_none());
        let id = db.register(&source, None)?.checkout.id;
        check_registration(&account, &source)?;
        let moved = root.path().join("moved");
        std::fs::rename(&source, &moved)?;
        let error = check_registration(&account, &moved)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("parcela -w {id} reconnect")),
            "{error}"
        );
        Ok(())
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
