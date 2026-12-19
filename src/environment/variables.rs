//! The variables every service, hook and task sees, and the runtime directory they name.
use crate::{
    project::config::Manifest,
    share::Share,
    state::private,
    state::registry::{Registry, Session, Workspace},
    state::workspace::{Endpoint, Role},
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub(super) fn for_session(
    manifest: &Manifest,
    workspace: &Workspace,
    runtime: &Path,
    session: &Session,
    share: &Share,
    mut tools: BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    tools.extend(build(
        manifest,
        workspace,
        runtime,
        session.public_url.as_deref().unwrap_or_default(),
        session.backend_port,
        &session.endpoints(manifest.default_service.as_deref()),
        &session.ports,
        share,
    )?);
    Ok(tools)
}

/// A task or teardown resolves tools afresh and uses the last run's ports, without sharing.
pub(super) fn for_command(
    registry: &Registry,
    manifest: &Manifest,
    workspace: &Workspace,
    runtime: &Path,
) -> Result<BTreeMap<String, String>> {
    let mut tools = checkout_tools(&workspace.source)?;
    if let Some(session) = registry.session(&workspace.id)? {
        return for_session(
            manifest,
            workspace,
            runtime,
            &session,
            &Share::default(),
            tools,
        );
    }
    let url = crate::environment::lifecycle::optional_url(registry, workspace)?;
    tools.extend(build(
        manifest,
        workspace,
        runtime,
        url.as_deref().unwrap_or_default(),
        None,
        &[],
        &BTreeMap::new(),
        &Share::default(),
    )?);
    Ok(tools)
}

/// Resolve tool versions once, before a restart stops anything. A checkout that is gone,
/// as for `hooks.teardown` after `rm`, pins nothing.
pub fn checkout_tools(checkout: &Path) -> Result<BTreeMap<String, String>> {
    match crate::state::host::Host::current()?.env.command {
        Some(command) if checkout.is_dir() => tools(&command, checkout),
        _ => Ok(BTreeMap::new()),
    }
}

/// The variables `command` prints as a JSON object when run in `directory`. A `null` value, as
/// `direnv export json` prints for a variable to unset, keeps the inherited one.
pub(crate) fn tools(command: &str, directory: &Path) -> Result<BTreeMap<String, String>> {
    let mut shell = Command::new("/bin/sh");
    shell.arg("-c").arg(command).current_dir(directory);
    command_env(&mut shell, &BTreeMap::new());
    let failed = || format!("env.command `{command}` in {}", directory.display());
    let output =
        crate::process::capture(&mut shell, TOOLS_TIMEOUT, 1 << 20).with_context(failed)?;
    ensure!(
        output.status.success(),
        "{} failed with exit code {}: {}",
        failed(),
        crate::process::exit_code(output.status),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let printed: BTreeMap<String, Option<String>> = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("{} must print a JSON object of strings", failed()))?;
    let variables: BTreeMap<_, _> = printed
        .into_iter()
        .filter_map(|(key, value)| Some((key, value?)))
        .collect();
    ensure!(
        variables.iter().all(|(key, value)| !key.is_empty()
            && !key.contains(['=', '\0'])
            && !value.contains('\0')),
        "{} printed an invalid environment variable",
        failed()
    );
    Ok(variables)
}
/// A version manager may resolve plugins or read many files, but never prompt: stdin is closed.
const TOOLS_TIMEOUT: Duration = Duration::from_secs(30);
/// The variables every service and task sees. Without a run, pass no endpoints or ports.
#[allow(clippy::too_many_arguments)]
pub fn build(
    manifest: &Manifest,
    workspace: &Workspace,
    runtime: &std::path::Path,
    url: &str,
    port: Option<u16>,
    endpoints: &[Endpoint],
    ports: &BTreeMap<String, u16>,
    share: &Share,
) -> Result<BTreeMap<String, String>> {
    let mut context = WorkspaceContext {
        id: &workspace.id,
        project_id: &workspace.project_id,
        role: workspace.role,
        label: &workspace.label,
        source: &workspace.source,
        generation: workspace.generation,
    }
    .variables(runtime)?;
    context.extend([
        ("PARCELA_URL".into(), url.into()),
        ("PARCELA_HOSTNAME".into(), workspace.hostname.clone()),
        ("PARCELA_SHARE_HOSTS".into(), share.hosts(endpoints)),
        (
            "BROWSER".into(),
            browser(runtime)
                .to_str()
                .context("non-UTF-8 runtime path")?
                .into(),
        ),
    ]);
    if manifest.services.is_empty() {
        context.remove("PARCELA_URL");
        context.remove("PARCELA_HOSTNAME");
    }
    if let Some(port) = port {
        context.insert("PORT".into(), port.to_string());
    }
    for (service, hostname) in manifest.service_hosts(&workspace.hostname)? {
        let prefix = format!(
            "PARCELA_SERVICE_{}",
            service.to_ascii_uppercase().replace('-', "_")
        );
        let endpoint = endpoints
            .iter()
            .find(|endpoint| endpoint.service == service);
        let service_url = endpoint.map_or_else(
            || url.replacen(&workspace.hostname, &hostname, 1),
            |endpoint| endpoint.public_url.clone(),
        );
        context.insert(format!("{prefix}_URL"), service_url);
        context.insert(format!("{prefix}_HOSTNAME"), hostname);
        if let Some(port) = endpoint.map(|endpoint| endpoint.backend_port).or_else(|| {
            (Some(service.as_str()) == manifest.default_service.as_deref())
                .then_some(port)
                .flatten()
        }) {
            context.insert(format!("{prefix}_PORT"), port.to_string());
        }
    }
    for (name, port) in ports {
        context.insert(
            crate::project::config::port_variable(name),
            port.to_string(),
        );
    }
    context.extend(crate::project::compose::environment(
        manifest,
        &workspace.source,
        runtime,
        &workspace.label,
    )?);
    for (key, value) in &manifest.environment {
        let resolved = resolve(key, value, &context)?;
        context.insert(key.clone(), resolved);
    }
    Ok(context)
}

/// The shared process environment has no routing or registry state.
pub(super) struct WorkspaceContext<'a> {
    pub id: &'a str,
    pub project_id: &'a str,
    pub role: Role,
    pub label: &'a str,
    pub source: &'a Path,
    pub generation: i64,
}

impl WorkspaceContext<'_> {
    pub fn variables(self, runtime: &Path) -> Result<BTreeMap<String, String>> {
        Ok(BTreeMap::from([
            ("PARCELA_PROJECT_ID".into(), self.project_id.into()),
            ("PARCELA_ROLE".into(), self.role.as_str().into()),
            ("PARCELA_ENVIRONMENT_ID".into(), self.id.into()),
            ("PARCELA_GENERATION".into(), self.generation.to_string()),
            (
                "PARCELA_RUNTIME_DIR".into(),
                runtime.to_str().context("non-UTF-8 runtime path")?.into(),
            ),
            (
                "PARCELA_DATA_DIR".into(),
                runtime
                    .join("data")
                    .to_str()
                    .context("non-UTF-8 runtime path")?
                    .into(),
            ),
            ("PARCELA_ENVIRONMENT_NAME".into(), self.label.into()),
            (
                "PARCELA_PRIMARY_DIR".into(),
                crate::project::config::main_checkout(self.source)
                    .unwrap_or_else(|| self.source.to_owned())
                    .to_str()
                    .context("non-UTF-8 checkout path")?
                    .into(),
            ),
            ("HOST".into(), "127.0.0.1".into()),
        ]))
    }
}

fn placeholder(value: &str) -> Option<(&str, &str, &str)> {
    let (prefix, reference) = value.split_once("${")?;
    let (name, rest) = reference.split_once('}')?;
    Some((prefix, name, rest))
}

/// Inspect only names in the declared templates. An input value may
/// contain literal dollar signs and is never itself a template.
pub(crate) fn referenced_names(mut value: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let (_, name, rest) = placeholder(value)?;
        value = rest;
        Some(name)
    })
    .filter(|name| crate::project::config::variable_name(name))
}

/// Insert `${NAME}` placeholders from `context`; an unknown placeholder is an error.
pub(crate) fn resolve(
    key: &str,
    value: &str,
    context: &BTreeMap<String, String>,
) -> Result<String> {
    // Expand only the template. Dollar signs in a resolved credential
    // are literal, regardless of the order of the environment keys.
    let mut resolved = String::new();
    let mut rest = value;
    let missing = || format!("unresolved placeholder in env {key}");
    while let Some((prefix, name, suffix)) = placeholder(rest) {
        let input = context.get(name).with_context(missing)?;
        ensure!(
            resolved.len() + prefix.len() + input.len() <= 128 * 1024,
            "expanded env {key} exceeds 128 KiB"
        );
        resolved.push_str(prefix);
        resolved.push_str(input);
        rest = suffix;
    }
    ensure!(!rest.contains("${"), "unresolved placeholder in env {key}");
    ensure!(
        resolved.len() + rest.len() <= 128 * 1024,
        "expanded env {key} exceeds 128 KiB"
    );
    resolved.push_str(rest);
    Ok(resolved)
}
pub(crate) fn command_env(command: &mut Command, context: &BTreeMap<String, String>) {
    // Another environment's variables would point at its ports and directories.
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("PARCELA_") {
            command.env_remove(key);
        }
    }
    command.env_remove("PORT");
    command.envs(context);
}
pub(super) fn prepare_directory(registry: &Registry, workspace: &Workspace) -> Result<PathBuf> {
    private::directory(&registry.state_path().join("environments"))?;
    let path = registry.runtime_path(workspace);
    private::directory(&path)?;
    for name in ["data", "tmp", "log", "cache", "bin"] {
        private::directory(&path.join(name))?;
    }
    let parcela = crate::process::installed_executable().context("find installed parcela")?;
    let parcela = parcela.to_str().context("non-UTF-8 Parcela path")?;
    let shim = browser(&path);
    let script = format!(
        "#!/bin/sh\nexec '{}' browse \"$@\"\n",
        parcela.replace('\'', "'\\''")
    );
    // Running processes may call the shim at any moment, so it is replaced only when it changes.
    if std::fs::read(&shim).ok().as_deref() != Some(script.as_bytes()) {
        private::write_executable(&shim, script.as_bytes())?;
    }
    Ok(path)
}
/// The `BROWSER` every process sees: one executable path, as Python's `webbrowser` requires.
fn browser(runtime: &std::path::Path) -> PathBuf {
    runtime.join("bin").join("browser")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn resolved_inputs_are_literal_and_bounded() {
        let context = BTreeMap::from([
            ("A".into(), "${B}".into()),
            ("B".into(), "secret".into()),
            ("LONG".into(), "x".repeat(65537)),
        ]);
        assert_eq!(
            resolve("X", "x${A}-${B}!", &context).unwrap(),
            "x${B}-secret!"
        );
        for invalid in ["${UNKNOWN}", "${B", "${LONG}${LONG}"] {
            assert!(resolve("X", invalid, &context).is_err());
        }
    }

    /// `tool` prints `version`, from `<root>/<version>/bin`, like one version manager install.
    fn install(root: &Path, version: &str) -> PathBuf {
        let bin = root.join(version).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let tool = bin.join("tool");
        std::fs::write(&tool, format!("#!/bin/sh\necho {version}\n")).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    fn tool(path: &str, context: &BTreeMap<String, String>) -> String {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "tool"]).env("PATH", path);
        command_env(&mut command, context);
        let output = command.output().unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn the_checkout_pins_tool_versions_over_a_stale_inherited_path() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let old = install(&root, "4.0.9");
        install(&root, "4.0.10");
        let checkout = root.join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        std::fs::write(checkout.join(".tool-version"), "4.0.10\n").unwrap();
        // A version manager that, like `mise env --json`, puts the pinned version ahead of PATH.
        let manager = root.join("manager");
        std::fs::write(
            &manager,
            format!(
                "#!/bin/sh\nprintf '{{\"PATH\":\"%s:%s\",\"UNSET\":null}}' \"{}/$(cat .tool-version)/bin\" \"$PATH\"\n",
                root.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&manager, std::fs::Permissions::from_mode(0o755)).unwrap();

        // The proxy was started from a shell that had 4.0.9 active.
        let stale = format!("{}:/usr/bin:/bin", old.display());
        assert_eq!(tool(&stale, &BTreeMap::new()), "4.0.9");

        let command = format!("PATH={stale} {}", manager.display());
        let variables = tools(&command, &checkout).unwrap();
        assert!(!variables.contains_key("UNSET"), "{variables:?}");
        assert_eq!(tool(&stale, &variables), "4.0.10");
    }

    #[test]
    fn a_failing_or_malformed_env_command_names_itself() {
        let directory = tempfile::tempdir().unwrap();
        let error = tools("echo broken >&2; exit 3", directory.path()).unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("env.command `echo broken >&2; exit 3`")
                && message.contains("exit code 3")
                && message.contains("broken"),
            "{message}"
        );
        for printed in ["echo '[]'", "echo '{\"PATH\": 1}'", "echo nope"] {
            let message = format!("{:#}", tools(printed, directory.path()).unwrap_err());
            assert!(message.contains("JSON object of strings"), "{message}");
        }
        for invalid in [r#"{"a=b":"secret"}"#, r#"{"a":"secret\u0000"}"#] {
            let error = tools(&format!("printf '%s' '{invalid}'"), directory.path()).unwrap_err();
            assert!(error.to_string().contains("invalid environment variable"));
        }
    }

    #[test]
    fn the_env_command_runs_in_the_checkout_without_another_environments_variables() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let variables = tools(
            "printf '{\"HERE\":\"%s\",\"PORT\":\"%s\"}' \"$PWD\" \"${PORT-unset}\"",
            &root,
        )
        .unwrap();
        assert_eq!(variables["HERE"], root.to_str().unwrap());
        assert_eq!(variables["PORT"], "unset");
    }
}
