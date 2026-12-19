use clap::builder::styling::{AnsiColor, Styles};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

/// Keep the same accent on help headings and commands.
const STYLES: Styles = Styles::styled()
    .header(AnsiColor::Cyan.on_default().bold())
    .usage(AnsiColor::Cyan.on_default().bold())
    .literal(AnsiColor::Cyan.on_default().bold())
    .placeholder(AnsiColor::Cyan.on_default())
    .error(AnsiColor::Red.on_default().bold())
    .valid(AnsiColor::Green.on_default())
    .invalid(AnsiColor::Yellow.on_default());

const QUICK_START: &str = "Run local services with a separate HTTPS URL for each worktree

  parcela init              Set up a project, then review parcela.yaml
  parcela up -d --no-share  Start locally in the background
  parcela create NAME       Create another worktree
  parcela status            Check services and URLs
  parcela logs              Read service output
  parcela ui                Open the dashboard
  parcela down              Stop this worktree

Run parcela --help for all commands or parcela help <command> for details.";

const REFERENCE: &str = "Run local services with a separate HTTPS URL for each worktree

Commands:
  Run           init  up  restart  down  task  run
  Inspect       context  status  wait  logs  url  open  ui  doctor
  Worktrees     create  register  rm  snapshot  restore
  Share         sharing  devices  browse  bookmark
  Local setup   config  server  trust  relay  autostart
  Tools         upgrade  telemetry  completion  skill

Run parcela with no command for this checkout, or parcela help <command> for details.";

#[derive(Parser)]
#[command(version = env!("PARCELA_VERSION"), styles = STYLES,
    about = QUICK_START, long_about = REFERENCE,
    help_template = "{usage-heading} {usage}\n\n{about}\n\nOptions:\n{options}")]
pub struct Args {
    #[command(flatten)]
    pub global: Global,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(clap::Args, Clone)]
#[command(next_help_heading = "Global options")]
pub struct Global {
    /// Checkout directory
    #[arg(short = 'C', long, global = true, default_value = ".")]
    pub path: PathBuf,
    /// State directory [env: PARCELA_STATE_DIR]
    #[arg(long, global = true)]
    pub state_dir: Option<PathBuf>,
    /// Environment by name, URL or ID, instead of --path
    #[arg(short, long, global = true, conflicts_with = "path")]
    pub workspace: Option<String>,
    /// Print JSON (default when not a terminal)
    #[arg(long, global = true)]
    pub json: bool,
}

/// A parsed invocation with its command resolved.
pub struct Cli {
    pub path: PathBuf,
    pub state_dir: Option<PathBuf>,
    pub workspace: Option<String>,
    pub json: bool,
    pub command: Command,
}

impl Cli {
    pub fn new(global: Global, command: Command) -> Self {
        Self {
            path: global.path,
            state_dir: global.state_dir,
            workspace: global.workspace,
            json: global.json,
            command,
        }
    }
}

#[derive(clap::Args)]
pub struct Naming {
    /// Environment name (default: the worktree name)
    #[arg(long, conflicts_with_all = ["primary", "workspace"])]
    pub name: Option<String>,
    /// Use the project's main URL
    #[arg(long, conflicts_with = "workspace")]
    pub primary: bool,
}

impl From<Naming> for parcela::project::startup::Request {
    fn from(naming: Naming) -> Self {
        Self {
            name: naming.name,
            primary: naming.primary,
        }
    }
}

/// The same flags and environment variables apply to up, restart and their preview.
#[derive(clap::Args)]
#[group(skip)]
pub struct Sharing {
    /// Also serve at .local names on the LAN
    #[arg(long, hide_env_values = true, env = "PARCELA_LAN", value_parser = clap::builder::FalseyValueParser::new())]
    pub lan: bool,
    /// LAN address for --lan (default: detected)
    #[arg(long, value_name = "IP")]
    pub lan_ip: Option<std::net::Ipv4Addr>,
    /// Also serve on your tailnet with tailscale serve
    #[arg(long, hide_env_values = true, env = "PARCELA_TAILSCALE", value_parser = clap::builder::FalseyValueParser::new())]
    pub tailscale: bool,
    /// Serve at <name>.<DOMAIN> using the enrolled Service or a loopback HTTP bridge
    #[arg(
        long = "domain",
        hide_env_values = true,
        env = "PARCELA_DOMAIN",
        value_name = "DOMAIN",
        value_delimiter = ','
    )]
    pub domains: Vec<String>,
    /// Loopback HTTP port for --domain. Alone, select saved domains or change only the current domain listener on restart [default: 1480]
    #[arg(long, hide_env_values = true, env = "PARCELA_DOMAIN_PORT")]
    pub domain_port: Option<String>,
    /// Disable all sharing for this run, including host and environment defaults
    #[arg(long)]
    pub no_share: bool,
}

/// Flags on both startup paths, including the private detached launch.
#[derive(clap::Args)]
pub struct StartOptions {
    /// Stop a preview after this duration, including startup (30s, 30m, 2h, 1d)
    #[arg(long = "ttl", id = "ttl", value_name = "DURATION", value_parser = super::idle::expiry)]
    pub expires_at_unix_ms: Option<u64>,
    /// Run in the background
    #[arg(short, long)]
    pub detach: bool,
    /// Run the setup hook again
    #[arg(long)]
    pub setup: bool,
    /// Port for the main service
    #[arg(long, value_parser = clap::value_parser!(u16).range(1024..))]
    pub backend_port: Option<u16>,
    #[command(flatten)]
    pub sharing: Sharing,
    /// Readiness timeout in seconds, instead of readiness_timeout_seconds
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=86400), hide = true)]
    pub readiness_timeout: Option<u64>,
    #[arg(long, hide = true)]
    pub launch_file: Option<PathBuf>,
}

#[derive(clap::Args)]
pub struct Create {
    /// Preview environment name
    pub name: String,
    /// New checkout directory (default: a sibling named <repository>-<name>)
    #[arg(long)]
    pub directory: Option<PathBuf>,
    /// Source revision (default: Git HEAD or jj @). Git is detached unless a branch is selected
    #[arg(long)]
    pub revision: Option<String>,
    /// Check out an existing local Git branch
    #[arg(long, value_name = "NAME", conflicts_with_all = ["revision", "new_branch"])]
    pub branch: Option<String>,
    /// Create a new Git branch from HEAD or --revision
    #[arg(long, value_name = "NAME")]
    pub new_branch: Option<String>,
    /// Restore a named data snapshot before the first start
    #[arg(long)]
    pub from: Option<String>,
    /// Start the new environment in the background and wait for readiness
    #[arg(long)]
    pub up: bool,
    /// Stop the started preview after this duration (30s, 30m, 2h, 1d)
    #[arg(long = "ttl", id = "ttl", value_name = "DURATION", value_parser = super::idle::expiry, requires = "up")]
    pub expires_at_unix_ms: Option<u64>,
    #[command(flatten, next_help_heading = "Sharing with --up")]
    pub sharing: Sharing,
}

#[derive(Subcommand)]
pub enum Command {
    /// Create a parcela.yaml
    Init {
        /// Print the setup prompt for a coding agent without inspecting the project
        #[arg(long, conflicts_with_all = ["command", "name"])]
        prompt: bool,
        /// Print the proposed YAML without writing files (also when piped)
        #[arg(long, conflicts_with = "prompt")]
        dry_run: bool,
        /// Project name
        #[arg(long)]
        name: Option<String>,
        /// Web service command (required when detection fails)
        #[arg(long)]
        command: Option<String>,
    },
    /// Reserve names for this checkout without running the project
    Register {
        #[command(flatten)]
        naming: Naming,
        /// Reconnect a stopped environment to this moved checkout
        #[arg(long, value_name = "ENV", conflicts_with_all = ["name", "primary", "workspace"])]
        reconnect: Option<String>,
    },
    /// Create a Git worktree or jj workspace and optionally start it
    Create(Create),
    /// Save a stopped environment's data
    Snapshot {
        /// New immutable snapshot name
        name: String,
    },
    /// Restore a data snapshot into a new environment
    Restore {
        /// Snapshot to restore
        name: String,
    },
    /// Start the environment
    Up {
        #[command(flatten)]
        naming: Naming,
        #[command(flatten)]
        options: StartOptions,
    },
    /// Stop the environment
    #[command(visible_alias = "stop")]
    Down {
        /// Release a run left behind after reboot. Use the exact command from status
        #[arg(long, value_name = "RUN", conflicts_with_all = ["idle", "all", "all_projects"])]
        release_stale: Option<i64>,
        /// Stop one explicitly selected preview only after rechecking recorded inactivity
        #[arg(long, value_name = "AGE", value_parser = super::idle::interval, conflicts_with_all = ["all", "all_projects"])]
        idle: Option<u64>,
        /// Stop all of this project's environments
        #[arg(long, conflicts_with = "workspace")]
        all: bool,
        /// Stop all environments
        #[arg(long, conflicts_with_all = ["workspace", "all"])]
        all_projects: bool,
    },
    /// Restart the environment, or replace one service in the live run
    Restart {
        /// Service to restart alone, using the current run's configuration
        service: Option<String>,
        #[command(flatten)]
        options: StartOptions,
    },
    /// Show environments and their URLs
    #[command(alias = "ls")]
    Status {
        /// Review private previews by time since recorded use (30m, 2h, 1d)
        #[arg(long, value_name = "AGE", value_parser = super::idle::interval, conflicts_with_all = ["workspace", "current"])]
        idle: Option<u64>,
        /// Show process details for the current checkout
        #[arg(long, conflicts_with = "workspace")]
        current: bool,
    },
    /// Wait for the selected run to be ready without starting or stopping it
    Wait {
        /// Seconds to wait for readiness
        #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u64).range(1..=86400))]
        timeout: u64,
    },
    /// Start the local server if needed and print a one-use dashboard link (5 minutes)
    Ui,
    /// Offer URLs or files to the environment's browsers ($BROWSER)
    Browse {
        /// http(s) URLs, file:// URLs or absolute file paths
        #[arg(required = true)]
        targets: Vec<String>,
    },
    /// Show logs
    Logs {
        /// Service name
        service: Option<String>,
        /// Lines to show per service
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..=10000))]
        tail: u32,
        /// Follow log output
        #[arg(short, long)]
        follow: bool,
    },
    /// Print the environment's URL
    Url {
        /// Service name
        service: Option<String>,
    },
    /// Open the environment's URL in the browser
    Open {
        /// Service name
        service: Option<String>,
    },
    /// Remove a stopped environment
    Rm {
        /// Remove environments whose checkout is gone
        #[arg(long, conflicts_with = "workspace")]
        prune: bool,
        /// Also delete the runtime data directory; with --orphans, delete the listed directories
        #[arg(long)]
        data: bool,
        /// Preview cleanup without running hooks, contacting Docker or changing state
        #[arg(long, conflicts_with = "orphans")]
        dry_run: bool,
        /// List data directories no registered environment owns
        #[arg(long, conflicts_with_all = ["workspace", "prune"])]
        orphans: bool,
    },
    /// Review a stopped shared host and confirm startup in this terminal
    Bookmark {
        /// Bare hostname, without a URL path. JSON output only previews the run
        #[arg(conflicts_with_all = ["path", "workspace"])]
        host: String,
    },
    /// Preview sharing for a new run without starting anything
    Sharing {
        #[command(flatten)]
        naming: Naming,
        #[command(flatten)]
        sharing: Sharing,
    },
    /// Check the setup
    Doctor {
        /// Caddy binary to probe instead of caddy on PATH.
        #[arg(long, hide = true)]
        caddy: Option<String>,
    },
    /// Manage this account's local HTTPS server and dashboard
    #[command(
        alias = "proxy",
        long_about = "Show this account's local server status. HTTP environments and `parcela ui` start the server automatically. Each OS account has its own server and needs a different HTTPS port."
    )]
    Server {
        #[command(subcommand)]
        command: Option<ServerCommand>,
    },
    /// Start environments left running again at login
    Autostart {
        #[command(subcommand)]
        command: Option<AutostartCommand>,
    },
    /// Manage browser access to LAN and paired domain shares
    Devices {
        #[command(subcommand)]
        command: Option<DevicesCommand>,
    },
    /// Manage the local relay and optional LAN entry points
    Relay {
        #[command(subcommand)]
        command: Option<RelayCommand>,
    },
    /// Trust the local certificate authority
    Trust {
        /// Print the CA certificate path
        #[arg(long, conflicts_with_all = ["export", "remove"])]
        print: bool,
        /// Print the CA certificate, to copy to other devices
        #[arg(long, conflicts_with_all = ["remove", "fingerprint"])]
        export: bool,
        /// Print the CA certificate's SHA-256 fingerprint, to compare on another device
        #[arg(long, conflicts_with_all = ["print", "remove"])]
        fingerprint: bool,
        /// Remove the CA from the system trust store
        #[arg(long)]
        remove: bool,
        /// Caddy binary.
        #[arg(long, hide = true)]
        caddy: Option<String>,
    },
    /// Run a command as the web service
    Run {
        #[command(flatten)]
        naming: Naming,
        /// Port for the command
        #[arg(long, value_parser = clap::value_parser!(u16).range(1024..))]
        backend_port: Option<u16>,
        /// Readiness timeout in seconds
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=86400), hide = true)]
        readiness_timeout: u64,
        /// Command and arguments
        #[arg(last = true, required = true, allow_hyphen_values = true)]
        argv: Vec<String>,
    },
    /// Run a task
    Task {
        /// Task name
        name: String,
        /// Extra arguments for a task with a command list
        #[arg(last = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Upgrade Parcela
    Upgrade {
        /// Install the newest build of main
        #[arg(long)]
        nightly: bool,
    },
    /// Reattach to services left running
    #[command(hide = true)]
    Recover {
        /// Run in the background
        #[arg(short, long)]
        detach: bool,
    },
    /// Preview names, services, dependencies and hooks without running them
    Context(Naming),
    /// Print the agent skill
    #[command(long_flag = "skill")]
    Skill,
    /// Print shell completions
    Completion {
        /// Shell
        shell: clap_complete::Shell,
    },
    /// Serve a Compose service's container port on $PORT
    #[command(hide = true)]
    ComposeForward { service: String, port: u16 },
    /// Manage host settings
    Config {
        #[command(subcommand)]
        command: Option<ConfigCommand>,
    },
    /// Manage anonymous usage data
    Telemetry {
        #[command(subcommand)]
        command: Option<TelemetryCommand>,
    },
}

#[derive(Subcommand)]
pub enum ConfigCommand {
    /// List settings
    #[command(visible_alias = "ls")]
    List,
    /// Print a setting
    Get {
        /// Setting key
        key: String,
    },
    /// Change a setting
    Set {
        /// Setting key
        key: String,
        /// New value
        value: String,
    },
    /// Add a value to a list setting
    Add {
        /// Setting key
        key: String,
        /// Value to add
        value: String,
    },
    /// Remove a value from a list setting
    Remove {
        /// Setting key
        key: String,
        /// Value to remove
        value: String,
    },
    /// Remove a setting
    Unset {
        /// Setting key
        key: String,
    },
    /// Print the config file path
    Path,
}

#[derive(Subcommand, Clone, Copy)]
pub enum TelemetryCommand {
    /// Show whether it is on
    Status,
    /// Turn it on
    Enable,
    /// Turn it off
    Disable,
}

#[derive(Subcommand)]
pub enum ServerCommand {
    /// Start the server in the background
    Start {
        #[command(flatten)]
        listen: Listen,
    },
    /// Stop routing without stopping applications
    Stop,
    /// Restart the server and end dashboard sessions
    Restart {
        #[command(flatten)]
        listen: Listen,
    },
    /// Refresh a running server after an update
    Refresh,
    /// List open pull requests once with the configured GitHub App (Linux)
    Inbox,
    /// Serve an isolated GitHub team viewer on a private socket (Linux x86_64)
    Reviews {
        /// Absolute path to the private viewer configuration
        #[arg(long)]
        config: PathBuf,
    },
    /// Show the server's status (default)
    Status,
    /// Run in the foreground for diagnostics
    Run {
        #[command(flatten)]
        listen: Listen,
    },
}

#[derive(Subcommand, Clone, Copy)]
pub enum AutostartCommand {
    /// Show whether autostart is enabled
    Status,
    /// Start environments left running at each login
    Enable,
    /// Stop starting environments at login
    Disable,
    /// Start environments left running now
    #[command(hide = true)]
    Run,
}

#[derive(clap::Subcommand)]
pub enum DevicesCommand {
    /// List pending and paired devices
    List,
    /// Allow a browser to open the requested share
    Approve {
        /// Device id, from `parcela devices`
        id: String,
    },
    /// Dismiss a pending request. The browser can ask again
    Deny {
        /// Device id, from `parcela devices`
        id: String,
    },
    /// Forget a device; it must ask again
    Revoke {
        /// Device id, from `parcela devices`
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        id: Option<String>,
        /// Forget every device
        #[arg(long)]
        all: bool,
    },
}

#[derive(clap::Subcommand)]
pub enum RelayCommand {
    /// Show whether the relay is installed
    Status,
    /// Install the relay
    Install {
        /// Install a separate multi-account Linux relay from an operator-owned map
        #[arg(long, conflicts_with_all = ["lan", "interface"], value_name = "FILE")]
        shared_lan: Option<PathBuf>,
        /// Install the LAN redirect instead: 443 and 80 on the LAN interface go to the proxy's
        /// LAN listener, so shared `.local` URLs need no port
        #[arg(long)]
        lan: bool,
        /// The interface for --lan (default: the one with the detected LAN address)
        #[arg(long, requires = "lan", value_name = "NAME")]
        interface: Option<String>,
    },
    /// Remove the local relay and macOS LAN redirect
    Uninstall {
        /// Remove only the multi-account Linux LAN relay
        #[arg(long)]
        shared_lan: bool,
    },
}

#[derive(clap::Args)]
pub struct Listen {
    /// HTTPS port (default: 1443) [env: PARCELA_HTTPS_PORT]
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..))]
    pub port: Option<u16>,
    /// Caddy binary.
    #[arg(long, hide = true)]
    caddy: Option<String>,
}

impl Listen {
    /// `--caddy`, else the host's `proxy.caddy`, else `caddy` on PATH.
    pub fn caddy(&self) -> String {
        self.caddy
            .clone()
            .unwrap_or_else(parcela::state::host::caddy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn command_index_matches_the_public_parser() {
        let mut listed = REFERENCE
            .split_once("Commands:\n")
            .unwrap()
            .1
            .split_once("\n\n")
            .unwrap()
            .0
            .lines()
            .flat_map(|line| line.trim().split_once("  ").unwrap().1.split_whitespace())
            .collect::<Vec<_>>();
        let parser = Args::command();
        let mut public = parser
            .get_subcommands()
            .filter(|c| !c.is_hide_set())
            .map(|c| c.get_name())
            .collect::<Vec<_>>();
        listed.sort_unstable();
        public.sort_unstable();
        assert_eq!(listed, public);
    }
}
