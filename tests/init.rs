use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;

/// The file `init` writes for `project`, with an optional comment above the command.
fn expected(project: &str, comment: Option<&str>, command: &str) -> String {
    let comment = comment.map_or(String::new(), |comment| format!("    # {comment}\n"));
    format!(
        "# yaml-language-server: $schema=https://parcela.run/schema/v1.json\n# Reference: https://parcela.run/docs/configuration/\nversion: 1\nproject: {project}\n\nservices:\n  web:\n{comment}    command: {command}\n    http:\n      healthcheck: /\n\n# Commands that prepare a new environment, such as installing packages or creating a database:\n# hooks:\n#   setup:\n#     command: bin/setup\n"
    )
}

fn cli(path: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--path")
        .arg(path)
        .arg("--state-dir")
        .arg(path.join("unused-state"))
        .env_remove("PARCELA_HTTPS_PORT")
        .args(args)
        .output()
        .unwrap()
}
fn init(path: &Path, args: &[&str]) -> String {
    let mut argv = vec!["init"];
    argv.extend_from_slice(args);
    let output = cli(path, &argv);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let doctor: serde_json::Value =
        serde_json::from_slice(&cli(path, &["--json", "doctor"]).stdout).unwrap();
    assert!(
        doctor["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|check| check["name"] == "config" && check["ok"] == true),
        "{doctor}"
    );
    assert!(!path.join("unused-state").exists());
    fs::read_to_string(path.join("parcela.yaml")).unwrap()
}
fn directory(t: &TempDir, name: &str) -> std::path::PathBuf {
    let path = t.path().canonicalize().unwrap().join(name);
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn init_names_the_project_after_the_directory() {
    let t = TempDir::new().unwrap();
    let path = directory(&t, "Notes App");
    let output = cli(&path, &["--json", "init", "--command", "bin/web"]);
    assert!(output.status.success());
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result["created"],
        serde_json::json!(path.join("parcela.yaml"))
    );
    assert_eq!(result["project"], "notes-app");
    assert_eq!(result["url"], "https://notes-app.localhost:1443");
    assert_eq!(result["services"]["web"], "bin/web");
    assert_eq!(
        fs::read_to_string(path.join("parcela.yaml")).unwrap(),
        expected("notes-app", None, "bin/web")
    );
}

#[test]
fn init_requires_a_command_instead_of_serving_the_checkout() {
    let t = TempDir::new().unwrap();
    let path = directory(&t, "unknown");
    fs::write(
        path.join(".env"),
        "DATABASE_URL=postgres://shared.invalid/shop",
    )
    .unwrap();
    for package in [None, Some(r#"{"scripts":{"dev":"  "}}"#)] {
        if let Some(package) = package {
            fs::write(path.join("package.json"), package).unwrap();
        }
        let output = cli(&path, &["init"]);
        assert_eq!(output.status.code(), Some(1));
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains("parcela init --command"), "{message}");
        assert!(message.contains("127.0.0.1:$PORT"), "{message}");
        assert!(!path.join("parcela.yaml").exists());
    }
}

#[test]
fn init_explains_data_isolation_without_copying_external_database_settings() {
    let t = TempDir::new().unwrap();
    let path = directory(&t, "shop");
    let settings =
        "DATABASE_URL=postgres://shared.invalid/shop\nREDIS_URL=redis://shared.invalid\n";
    fs::write(path.join(".env"), settings).unwrap();
    let output = cli(&path, &["--json", "init", "--command", "bin/web"]);
    assert!(output.status.success());
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let note = result["notes"][0].as_str().unwrap();
    assert!(note.contains("PARCELA_DATA_DIR"));
    assert!(note.contains("external database"));
    assert!(note.contains("Redis"));
    assert!(note.contains("https://parcela.run/docs/frameworks#separate-data"));
    assert!(!result.to_string().contains("shared.invalid"));
    assert_eq!(fs::read_to_string(path.join(".env")).unwrap(), settings);
    assert_eq!(
        fs::read_to_string(path.join("parcela.yaml")).unwrap(),
        expected("shop", None, "bin/web")
    );
}

#[test]
fn init_prints_the_url_on_the_port_from_parcela_https_port() {
    let t = TempDir::new().unwrap();
    let path = directory(&t, "notes");
    let output = Command::new(env!("CARGO_BIN_EXE_parcela"))
        .arg("--path")
        .arg(&path)
        .arg("--state-dir")
        .arg(path.join("unused-state"))
        .env("PARCELA_HTTPS_PORT", "4433")
        .args(["--json", "init", "--command", "bin/web"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["url"], "https://notes.localhost:4433");
    assert!(!path.join("unused-state").exists());
}

#[test]
fn init_suggests_the_command_from_project_files() {
    let t = TempDir::new().unwrap();
    let node = directory(&t, "node");
    fs::write(node.join("package.json"), r#"{"scripts":{"dev":"vite"}}"#).unwrap();
    assert_eq!(
        init(&node, &[]),
        expected(
            "node",
            Some("Vite dev server detected"),
            "npm run dev -- --port $PORT --host 127.0.0.1 --strictPort"
        )
    );
    let rails = directory(&t, "rails");
    fs::write(rails.join("Gemfile"), "").unwrap();
    fs::create_dir(rails.join("bin")).unwrap();
    fs::write(rails.join("bin/rails"), "").unwrap();
    assert_eq!(
        init(&rails, &["--name", "Shop Front"]),
        expected(
            "shop-front",
            Some("Rails app detected"),
            "bin/rails server -p $PORT -b 127.0.0.1"
        )
    );
    let custom = directory(&t, "custom");
    assert_eq!(
        init(&custom, &["--command", "bin/dev: --port $PORT"]),
        expected("custom", None, "'bin/dev: --port $PORT'")
    );
}

#[test]
fn init_never_overwrites_an_existing_manifest() {
    let t = TempDir::new().unwrap();
    let path = directory(&t, "kept");
    fs::write(path.join("parcela.yaml"), "web: mine\n").unwrap();
    let output = cli(&path, &["init"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        format!(
            "parcela: {} already exists; edit it, or check it with `parcela doctor`\n",
            path.join("parcela.yaml").display()
        )
    );
    assert_eq!(
        fs::read_to_string(path.join("parcela.yaml")).unwrap(),
        "web: mine\n"
    );
}

#[test]
fn init_recognizes_direct_dev_servers_without_running_package_scripts() {
    let t = TempDir::new().unwrap();
    for (lock, run) in [
        ("pnpm-lock.yaml", "pnpm run dev"),
        ("yarn.lock", "yarn dev"),
        ("bun.lock", "bun run dev"),
        ("bun.lockb", "bun run dev"),
    ] {
        let path = directory(&t, lock);
        fs::write(path.join(lock), "").unwrap();
        fs::write(
            path.join("package.json"),
            r#"{"scripts":{"dev":"next dev --turbopack"}}"#,
        )
        .unwrap();
        let text = init(&path, &["--name", "shop"]);
        assert!(text.contains(&format!("command: {run} --port $PORT --hostname 127.0.0.1")));
    }
    let django = directory(&t, "django");
    fs::write(django.join("manage.py"), "").unwrap();
    assert!(init(&django, &[]).contains("python3 manage.py runserver 127.0.0.1:$PORT"));
}

#[test]
fn ambiguous_package_scripts_need_an_explicit_command() {
    let t = TempDir::new().unwrap();
    let path = directory(&t, "custom");
    for script in [
        "node next-server.js",
        "vite --port 4000",
        "next dev && touch private",
        "vite build",
        "npm run api",
    ] {
        let package = serde_json::json!({"scripts": {"dev": script}});
        fs::write(path.join("package.json"), package.to_string()).unwrap();
        let attempt = cli(&path, &["init"]);
        assert!(!attempt.status.success());
        let message = String::from_utf8_lossy(&attempt.stderr);
        assert!(message.contains("--command") && !message.contains(script));
        assert!(!path.join("parcela.yaml").exists());
    }
    assert!(!path.join("private").exists());
    assert!(init(&path, &["--command", "bin/web"]).contains("command: bin/web"));
}

#[test]
fn setup_prompt_is_the_published_text_with_no_project_or_state_effects() {
    let t = TempDir::new().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_parcela"))
            .current_dir(t.path())
            .env_clear()
            .env("HOME", t.path())
            .args(["init", "--prompt"])
            .args(args)
            .output()
            .unwrap()
    };
    let result = run(&[]);
    assert!(result.status.success() && result.stderr.is_empty());
    let text = String::from_utf8(result.stdout).unwrap();
    let guide = include_str!("../docs/app/views/pages/getting-started.html.md");
    assert!(guide.contains(&format!("```text\n{text}```")));
    for part in [
        "PostgreSQL",
        "PARCELA_ENVIRONMENT_ID",
        "parcela sharing",
        "parcela init --dry-run",
        "parcela up --detach --no-share",
        "docs/configuration.md",
    ] {
        assert!(text.contains(part));
    }
    assert!(!run(&["--command", "bin/web"]).status.success());
    assert!(!run(&["--name", "shop"]).status.success());
    assert!(!run(&["--dry-run"]).status.success());
    assert_eq!(fs::read_dir(t.path()).unwrap().count(), 0);
}

#[test]
fn dry_run_prints_the_exact_file_and_skips_project_commands_and_state() {
    let temp = TempDir::new().unwrap();
    let project = directory(&temp, "My Shop");
    fs::write(project.join("manage.py"), "").unwrap();
    let config = temp.path().join("config.yaml");
    fs::write(
        &config,
        "env: {command: 'touch ran'}\nproxy: {port: 32110}\n",
    )
    .unwrap();
    let preview = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_parcela"))
            .current_dir(&project)
            .env_clear()
            .env("HOME", temp.path())
            .env("PARCELA_CONFIG", &config)
            .env("PARCELA_TELEMETRY_DEBUG", "1")
            .args(["init", "--dry-run"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
        assert_eq!(fs::read_dir(&project).unwrap().count(), 1);
        String::from_utf8(output.stdout).unwrap()
    };
    let detected = preview(&[]);
    assert_eq!(
        detected,
        expected(
            "my-shop",
            Some("Django manage.py detected"),
            "python3 manage.py runserver 127.0.0.1:$PORT"
        )
    );
    let flags = ["--name", "Other App", "--command", "touch ran # ignored"];
    let proposal = preview(&flags);
    let json: serde_json::Value =
        serde_json::from_str(&preview(&[&flags[..], &["--json"]].concat())).unwrap();
    assert_eq!(json["dry_run"], true);
    assert!(json.get("created").is_none());
    assert_eq!(
        json["path"],
        serde_json::json!(project.join("parcela.yaml"))
    );
    assert_eq!(json["yaml"], proposal);
    assert_eq!(json["url"], "https://other-app.localhost:32110");
    assert_eq!(json["services"]["web"], "touch ran # ignored");
    assert_eq!(init(&project, &flags), proposal);
}

#[test]
fn dry_run_refuses_ambiguous_commands_and_existing_manifests_without_reading_them() {
    let temp = TempDir::new().unwrap();
    let project = directory(&temp, "shop");
    let refused = |message: &str| {
        let output = cli(&project, &["init", "--dry-run"]);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.contains(message) && !error.contains("secret"),
            "{error}"
        );
        assert!(!project.join("unused-state").exists());
    };
    refused("no dev server");
    fs::write(
        project.join("package.json"),
        r#"{"scripts":{"dev":"touch secret"}}"#,
    )
    .unwrap();
    refused("custom dev script");
    let path = project.join("parcela.yaml");
    assert!(!path.exists());
    fs::write(&path, "secret").unwrap();
    refused("already exists");
    assert_eq!(fs::read_to_string(&path).unwrap(), "secret");
    let dangling = directory(&temp, "linked");
    std::os::unix::fs::symlink("missing", dangling.join("parcela.yaml")).unwrap();
    let output = cli(&dangling, &["init", "--dry-run", "--command", "bin/dev"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("already exists"));
    assert!(!dangling.join("missing").exists());
}
