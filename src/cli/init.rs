use super::output::Output;
use anyhow::{Context, Result, bail};
use parcela::{project::config::Manifest, proxy::frontdoor::FrontDoor};
use std::{fs, io::Write, path::Path};

const DOCS: &str = "https://parcela.run/docs/configuration/";
const DATA_NOTE: &str = concat!(
    "Separate URLs can still share data. Use PARCELA_DATA_DIR for SQLite and uploads.\n",
    "Give each environment its own external database and Redis key prefix.\n",
    "https://parcela.run/docs/frameworks#separate-data",
);
const SCHEMA: &str = "https://parcela.run/schema/v1.json";

/// Embed the same fenced prompt the documentation and homepage copy.
pub(super) fn agent_prompt() -> Result<&'static str> {
    include_str!("../../docs/app/views/pages/getting-started.html.md")
        .split_once("## Install it with your agent\n")
        .and_then(|(_, section)| section.split_once("\n```text\n"))
        .and_then(|(_, block)| block.split_once("```\n"))
        .map(|(prompt, _)| prompt)
        .context("missing setup prompt in the bundled guide")
}

/// A guessed dev server command and the evidence it came from.
struct Suggestion {
    command: String,
    reason: Option<&'static str>,
}

fn suggest(directory: &Path) -> Result<Suggestion> {
    if let Some(script) = fs::read_to_string(directory.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|package| package["scripts"]["dev"].as_str().map(str::to_owned))
        .filter(|script| !script.trim().is_empty())
    {
        let run = if directory.join("pnpm-lock.yaml").is_file() {
            "pnpm run dev"
        } else if directory.join("yarn.lock").is_file() {
            "yarn dev"
        } else if directory.join("bun.lock").is_file() || directory.join("bun.lockb").is_file() {
            "bun run dev"
        } else {
            "npm run dev --"
        };
        // Only append flags when we know which program receives them. Never
        // evaluate package scripts or copy their contents into parcela.yaml.
        let (flags, reason) = match script
            .split_ascii_whitespace()
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["vite"] | ["vite", "dev" | "serve"] => (
                "--port $PORT --host 127.0.0.1 --strictPort",
                "Vite dev server detected",
            ),
            ["next", "dev"] | ["next", "dev", "--turbo" | "--turbopack" | "--webpack"] => (
                "--port $PORT --hostname 127.0.0.1",
                "Next.js dev server detected",
            ),
            _ => bail!(
                "custom dev script detected. For agent setup, copy the output of `parcela init --prompt`. Otherwise run `parcela init --command '<your dev command>'` with a server that listens on 127.0.0.1:$PORT"
            ),
        };
        return Ok(Suggestion {
            command: format!("{run} {flags}"),
            reason: Some(reason),
        });
    }
    if directory.join("Gemfile").is_file() && directory.join("bin/rails").is_file() {
        return Ok(Suggestion {
            command: "bin/rails server -p $PORT -b 127.0.0.1".into(),
            reason: Some("Rails app detected"),
        });
    }
    if directory.join("manage.py").is_file() {
        return Ok(Suggestion {
            command: "python3 manage.py runserver 127.0.0.1:$PORT".into(),
            reason: Some("Django manage.py detected"),
        });
    }
    bail!(
        "no dev server detected. For agent setup, copy the output of `parcela init --prompt`. Otherwise run `parcela init --command '<your dev command>'` with a server that listens on 127.0.0.1:$PORT"
    )
}

/// Plain scalars stay readable; anything YAML could misread is single-quoted.
fn scalar(text: &str) -> String {
    let plain = !text.is_empty()
        && !text.contains(": ")
        && !text.contains(" #")
        && !text.ends_with(':')
        && !text.starts_with(|c: char| "-?:,[]{}#&*!|>'\"%@`~ ".contains(c))
        && ![
            "true", "false", "yes", "no", "on", "off", "y", "n", "null", "~",
        ]
        .contains(&text.to_ascii_lowercase().as_str());
    if plain {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "''"))
    }
}

pub fn run(
    directory: &Path,
    name: Option<&str>,
    command: Option<&str>,
    front_door: FrontDoor,
    dry_run: bool,
    out: Output,
) -> Result<()> {
    let directory = directory
        .canonicalize()
        .with_context(|| format!("resolve {}", directory.display()))?;
    anyhow::ensure!(
        directory.is_dir(),
        "{} is not a directory",
        directory.display()
    );
    let path = directory.join("parcela.yaml");
    if path.is_symlink() || path.try_exists()? {
        bail!(
            "{} already exists; edit it, or check it with `parcela doctor`",
            path.display()
        );
    }
    let suggestion = match command {
        Some(command) => Suggestion {
            command: command.to_owned(),
            reason: None,
        },
        None => suggest(&directory)?,
    };
    let project = match name {
        Some(name) => parcela::project::config::sanitize_label(name)
            .context("--name needs letters or digits for a DNS-safe project name")?,
        None => parcela::project::config::inferred_project_name(&directory)?,
    };
    let mut text = format!(
        "# yaml-language-server: $schema={SCHEMA}\n# Reference: {DOCS}\nversion: 1\nproject: {project}\n\nservices:\n  web:\n"
    );
    if let Some(reason) = suggestion.reason {
        text.push_str(&format!("    # {reason}\n"));
    }
    text.push_str(&format!(
        "    command: {}\n    http:\n      healthcheck: /\n",
        scalar(&suggestion.command)
    ));
    text.push_str(
        "\n# Commands that prepare a new environment, such as installing packages or creating a database:\n# hooks:\n#   setup:\n#     command: bin/setup\n",
    );
    let manifest = Manifest::parse(&text).context(
        "the generated parcela.yaml would be invalid; choose another --name or --command",
    )?;
    let url = front_door.url(&manifest.hostname(true, "primary")?);
    let mut result = serde_json::json!({
        "project": manifest.project.name,
        "url": url,
        "services": {"web": suggestion.command},
        "notes": [DATA_NOTE],
    });
    if dry_run {
        result["dry_run"] = true.into();
        result["path"] = serde_json::json!(path);
        result["yaml"] = serde_json::json!(text);
        return out.emit(&result, |_| text);
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .with_context(|| format!("create {}", path.display()))?;
    file.write_all(text.as_bytes())?;
    result["created"] = serde_json::json!(path);
    out.emit(&result, |style| {
        format!(
            "{} Created {}\n  web  {}\n  url  {}\n\n{DATA_NOTE}\n\nReview the file and data bindings before running {}\n",
            style.ok(),
            path.display(),
            suggestion.command,
            style.url(&url),
            style.bold("parcela up --detach --no-share"),
        )
    })
}
