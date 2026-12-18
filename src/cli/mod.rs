mod args;
mod autostart;
mod bookmark;
mod commands;
mod config;
mod devices;
mod doctor;
mod environments;
mod idle;
mod init;
mod inventory;
mod lifecycle;
mod output;
mod proxy;
mod render;
mod sharing;
mod start;
mod telemetry;
mod upgrade;
mod wait;

use clap::{CommandFactory, FromArgMatches};

pub fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("__lan-publisher")) {
        let input = std::env::args_os().nth(2).unwrap_or_default();
        if let Err(e) = parcela::share::lan::publish(&input.to_string_lossy()) {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
        return;
    }
    // Keep clap's value sources so the sharing preview can explain flags vs environment.
    let matches = args::Args::command().get_matches();
    let args = args::Args::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    if let Err(error) = upgrade::prepare(&args) {
        let paint = parcela::paint::Paint::stderr();
        eprintln!(
            "{} {}",
            paint.paint("1;31", "parcela:"),
            paint.commands(&format!("{error:#}"))
        );
        std::process::exit(1);
    }
    // Read-only previews and the server process must not create first-run telemetry records.
    let session = (!matches!(
        args.command,
        Some(
            args::Command::Status { idle: Some(_), .. }
                | args::Command::Server {
                    command: None
                        | Some(
                            args::ServerCommand::Inbox
                                | args::ServerCommand::Reviews { .. }
                                | args::ServerCommand::Status
                                | args::ServerCommand::Run { .. }
                        )
                }
                | args::Command::Context(_)
                | args::Command::Wait { .. }
                | args::Command::Bookmark { .. }
                | args::Command::Sharing { .. }
                | args::Command::Rm { dry_run: true, .. }
                | args::Command::Init { prompt: true, .. }
                | args::Command::Init { dry_run: true, .. }
        )
    ))
    .then(|| telemetry::begin(args.global.state_dir.clone()));
    let result = match args.command {
        Some(command) => commands::run(args::Cli::new(args.global, command), &matches),
        None => commands::bare(args.global),
    };
    let code = match result {
        Ok(code) => code,
        Err(error) => {
            let paint = parcela::paint::Paint::stderr();
            eprintln!(
                "{} {}",
                paint.paint("1;31", "parcela:"),
                paint.commands(&format!("{error:#}"))
            );
            1
        }
    };
    if let Some(session) = session {
        session.finish(code);
    }
    std::process::exit(code);
}
