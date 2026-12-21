//! Local preparation and inspection never run project commands.
mod inspection;
pub(super) mod plan;
mod removal;
mod repository;
mod worktrees;
use super::account::catalog::{Sibling, document};
use crate::project::{
    checkout,
    config::{self, Manifest},
};
use anyhow::{Context, Result, ensure};
use clap::Args;
pub(super) use inspection::inspect;
pub(super) use removal::WorktreeRemoval;
pub use repository::Workspace;
pub(super) use repository::{Checkout, Repository};
use serde_json::{Value, json};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
pub(super) use worktrees::{inspect_worktrees, worktrees};

#[derive(Args, Default)]
#[command(
    about = "Preview parcela.yaml without running project commands",
    after_help = "Run without flags to inspect an existing project, including commands, readiness checks and snapshot paths. This does not register or start the checkout.\n\nExample\n  parcela init --command './dev --host 127.0.0.1 --port \"$PORT\"'\n\nReplace ./dev and its flags with your project's command. Review the preview, then repeat with --write."
)]
pub struct Init {
    /// Print a copyable prompt for adapting an unfamiliar project.
    #[arg(long, conflicts_with_all = ["name", "command", "write"])]
    prompt: bool,
    /// Register an existing project and print its private environment file path.
    /// No project commands run. Use a mode 600 JSON file of strings or nulls.
    #[arg(long, conflicts_with_all = ["prompt", "name", "command", "write"])]
    pub(super) inputs: bool,
    /// Project label. Defaults to the main checkout's directory name.
    #[arg(long)]
    name: Option<String>,
    /// Foreground HTTP server command. Bind exactly 127.0.0.1 on $PORT.
    #[arg(long, value_name = "COMMAND")]
    command: Option<String>,
    /// Create parcela.yaml from the supplied command. Never replace an existing file.
    #[arg(long, requires = "command")]
    write: bool,
}

const PROMPT: &str = r#"Inspect this checkout and propose a local Parcela configuration. Read the project's documentation, scripts and existing configuration without executing project code or printing secrets. Do not install tools, change trust, start services or expose anything to a network.

Show me the proposed parcela.yaml and explain what each command would do. Use version 1 and a lowercase project label. Keep service and hook commands in the manifest. Keep one-off tasks in the project's own tooling. Specify a foreground command for each service. Each HTTP server must bind 127.0.0.1 on its own $PORT, accept $PARCELA_HOSTNAME and return a 2xx response on its http.healthcheck path. Use $PARCELA_URL for its public origin. Leave http off workers. Identify dependencies, readiness checks, setup hooks, credentials and any external effects. Declare extra listeners as named ports. A port named cache supplies $PARCELA_PORT_CACHE.

Choose the project tools in a terminal inside the checkout. A new parcela up there remembers its tool directories for dashboard starts. Commands get a private HOME. Identify required variable names. Use ${NAME} in manifest env values. Keep secrets out of the checkout. Once the manifest exists, run parcela init to review commands and variable names without starting the project. With the owner's permission, parcela init --inputs registers the checkout and prints the private environment file path. Only the owner should fill in the file.

Explain which storage is shared and which is private to a checkout. Put local persistent files under $PARCELA_DATA_DIR. Isolate external databases, queues, caches and callback URLs explicitly. Do not copy production credentials or add destructive cleanup.

For a single web service, preview with parcela init --command '…' using the real foreground command. Ask before writing. Use --write only after review, and never replace an existing manifest. For a multi-service project, show the complete proposed file or diff. Keep sharing and machine policy out of the project. Wait for approval before running parcela up. Use the exact local HTTPS URLs returned after startup, and verify with parcela status --wait."#;
const EXAMPLE: &str = r#"./dev --host 127.0.0.1 --port "$PORT""#;

/// Render YAML using JSON string literals, preserving quotes, colons, hashes
/// and line breaks in the supplied shell command without interpreting it.
pub fn init(path: &Path, args: Init) -> Result<Value> {
    if args.prompt {
        return Ok(Value::String(PROMPT.to_owned()));
    }
    let dir = path
        .canonicalize()
        .with_context(|| format!("resolve {}", path.display()))?;
    ensure!(dir.is_dir(), "select a project directory with -C");
    if !args.write
        && args.command.is_none()
        && args.name.is_none()
        && let Some(root) = checkout::native_project_root(&dir)?
    {
        let file = root.join("parcela.yaml");
        ensure!(file.to_str().is_some(), "project path must be valid UTF-8");
        let manifest = project_manifest(&root)?;
        return Ok(json!({
            "path": file,
            "project": manifest.project.id,
            "written": false,
            "plan": plan::commands(&manifest),
            "teardown": manifest.hooks.teardown.as_ref().map(|hook| &hook.command),
            "next": "Use parcela init --inputs to register without starting and locate the private environment file. Run parcela up when ready.",
        }));
    }
    let file = dir.join("parcela.yaml");
    ensure!(file.to_str().is_some(), "project path must be valid UTF-8");
    match file.symlink_metadata() {
        Ok(_) => anyhow::bail!(
            "{} already exists. Review it in place or use parcela init --prompt",
            file.display()
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => (),
        Err(error) => return Err(error).with_context(|| format!("inspect {}", file.display())),
    }
    let name = match args.name {
        Some(name) => {
            config::dns_label(&name).context("choose a lowercase project label with --name")?;
            name
        }
        None => config::inferred_project_name(&dir)
            .context("supply a lowercase project label with --name")?,
    };
    ensure!(
        !args.write || args.command.is_some(),
        "review a real --command before using --write"
    );
    let command = args.command.as_deref().unwrap_or(EXAMPLE);
    let comment = if args.command.is_none() {
        "    # Example only. Replace ./dev and its flags with your foreground server.\n"
    } else {
        ""
    };
    let yaml = format!(
        "version: 1\nproject: {}\n\nservices:\n  web:\n{comment}    command: {}\n    http:\n      healthcheck: /\n",
        serde_json::to_string(&name)?,
        serde_json::to_string(command)?,
    );
    let parsed = Manifest::parse(&yaml).context("invalid project label or web command")?;
    ensure!(
        parsed.processes["web"].command.as_deref() == Some(command),
        "cannot represent this shell command exactly in YAML"
    );
    if args.write {
        let mut stage = tempfile::NamedTempFile::new_in(&dir)?;
        stage.write_all(yaml.as_bytes())?;
        stage.as_file().sync_all()?;
        stage.persist_noclobber(&file).with_context(|| {
            format!(
                "create {} without replacing an existing file",
                file.display()
            )
        })?;
        fs::File::open(&dir)?.sync_all()?;
    }
    Ok(json!({
        "path": file, "project": name, "yaml": yaml, "written": args.write,
        "example": args.command.is_none(), "prompt": PROMPT,
        "next": if args.write {
            "Review readiness, hooks and data isolation before running parcela up."
        } else if args.command.is_none() {
            "Replace the example with your own --command. Preview again before adding --write."
        } else {
            "Review this file, then repeat with --write to create it."
        },
    }))
}

fn project_manifest(source: &Path) -> Result<Manifest> {
    Manifest::parse(&document(source)?)
        .with_context(|| format!("invalid {}", source.join("parcela.yaml").display()))
}

#[derive(Args)]
#[command(
    about = "Create a sibling Git worktree or jj workspace without starting it",
    after_help = "Git checks out detached local HEAD. Commit a valid parcela.yaml for the same project first. Creating a jj workspace can record current edits. Use Git or jj directly to select another branch or revision."
)]
pub struct Create {
    /// Lowercase name for the new checkout, such as signup.
    name: String,
}

#[derive(Debug)]
pub(super) struct Created {
    pub sibling: Sibling,
    root: PathBuf,
    revision: String,
}

impl Created {
    pub fn report(&self) -> Value {
        let checkout = &self.sibling.checkout;
        json!({
            "name": checkout.label, "path": checkout.source, "root": self.root,
            "vcs": checkout.vcs, "revision": self.revision, "workspace": checkout.id,
            "next": "Review the new checkout and its data bindings. Run parcela up from a terminal inside that checkout to save eligible tool directories for dashboard starts.",
        })
    }
}

pub(super) fn create(
    path: &Path,
    args: Create,
    registered: &[PathBuf],
    home: Option<PathBuf>,
) -> Result<Created> {
    let path = path.canonicalize()?;
    let repo = Repository::locate(&path)?;
    ensure!(
        path.to_str().is_some(),
        "select a directory with a valid UTF-8 path"
    );
    let source = checkout::native_project_root(&path)?
        .context("no parcela.yaml in this checkout. Preview a project with parcela init")?;
    let (created, git) = if repo.vcs == "git" {
        let current = project_manifest(&source)?;
        let plan =
            checkout::GitSibling::for_cli(&source, &current.project.id, &args.name, registered)?;
        let created = plan.create(&source, &args.name)?;
        (created, Some(plan))
    } else {
        (
            checkout::create_jj_sibling(&source, &args.name, registered)?,
            None,
        )
    };
    let sibling = Sibling::prepare(&created.source, Some(&args.name), git.as_ref(), home)
        .with_context(|| format!("checkout retained at {}", created.root.display()))?;
    Ok(Created {
        sibling,
        root: created.root,
        revision: created.revision,
    })
}

#[cfg(test)]
mod tests;
