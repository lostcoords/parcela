//! A shared page may suggest this command. Only the signed-in OS user in a
//! terminal can approve the launch. No browser ticket or server-side grant.
use super::{output::Output, render, start};
use anyhow::{Context, Result, ensure};
use parcela::{
    environment::record::{Phase, Record},
    project::config::Manifest,
    share::Request,
    state::{
        host::Host,
        registry::{Registry, Session, SessionStatus, Workspace},
    },
};
use serde_json::{Value, json};
use std::{
    io::{self, IsTerminal, Write},
    path::Path,
    time::{Duration, Instant},
};

struct Review {
    workspace: Workspace,
    session: Session,
    manifest: Manifest,
    share: Request,
    summary: Value,
    identity: String,
    settings: Value,
}

fn review(registry: &Registry, host: &str) -> Result<Review> {
    let settings = Host::current()?;
    let (label, zone) = host
        .split_once('.')
        .context("enter a bare hostname, without a URL or path")?;
    ensure!(
        parcela::project::config::dns_label(label).is_ok()
            && settings
                .sharing
                .domains
                .iter()
                .any(|name| name.trim_end_matches('.').eq_ignore_ascii_case(zone)),
        "use a bare host under one of this account's configured domains"
    );
    let local = format!("{label}.localhost");
    let mut matches = Vec::new();
    for workspace in registry.list(None)? {
        if registry
            .hosts(&workspace.id)?
            .values()
            .any(|name| name == &local)
        {
            matches.push(workspace);
        }
    }
    let [workspace]: [Workspace; 1] = matches
        .try_into()
        .ok()
        .context("no unique worktree registered for this address")?;
    let identity = registry.verified_source(&workspace)?;
    let session = registry
        .session(&workspace.id)?
        .context("this worktree has no previous run")?;
    ensure!(
        session.kind == "up" && session.status == SessionStatus::Stopped,
        "only stopped worktrees previously started with up can be reopened"
    );
    let record = Record::read(&registry.runtime_path(&workspace), &session)?;
    ensure!(
        record.phase == Phase::Stopped
            && record.session.kind == "up"
            && record.expires_at_unix_ms.is_none(),
        "use parcela up to review interrupted or timed runs"
    );
    let manifest = Manifest::load(&workspace.source.join("parcela.yaml"))?;
    let hosts = manifest.service_hosts(&workspace.hostname)?;
    ensure!(
        registry.current(&workspace.source, &manifest)?.id == workspace.id
            && registry.hosts(&workspace.id)? == hosts
            && serde_json::to_value(&record.manifest)? == serde_json::to_value(&manifest)?
            && manifest
                .processes
                .values()
                .all(|process| process.compose.is_none()),
        "changed project or Compose services require an explicit parcela up"
    );
    let mut share = Request::default();
    settings.share(&mut share, &manifest, workspace.role);
    share.validate()?;
    let domains = share.domain_routes()?;
    ensure!(
        !share.lan
            && share.lan_ip.is_none()
            && !share.tailscale
            && record.share.tailscale.is_none()
            && domains.iter().any(|domain| domain.host(&local) == host),
        "bookmark startup requires saved domain-only sharing for this checkout"
    );
    record
        .share
        .check_reuse(&share)
        .context("the previous run used different sharing settings; use parcela up")?;
    let mut names = Vec::new();
    for domain in &domains {
        for (service, name) in &hosts {
            let host = domain.checked_host(name)?;
            if manifest.services[service].wildcard {
                names.push(format!("*.{host}"));
            }
            names.push(host);
        }
    }
    // SAFETY: getuid has no pointer arguments or error case.
    let uid = unsafe { libc::getuid() };
    let summary = json!({"state":"stopped", "uid":uid, "host":host, "workspace":workspace,
        "shared_hosts":names, "domain_port":domains[0].port, "pair_domains":share.pair_domains});
    Ok(Review {
        workspace,
        session,
        manifest,
        share,
        summary,
        identity,
        settings: serde_json::to_value(settings)?,
    })
}

pub(super) fn run(state: &Path, host: &str, out: Output) -> Result<i32> {
    ensure!(
        parcela::share::VARIABLES
            .iter()
            .all(|name| std::env::var_os(name).is_none()),
        "unset sharing environment variables to review saved sharing defaults"
    );
    let host = host.to_ascii_lowercase();
    let open = || Registry::open(state, false)?.context("no registered worktrees");
    let first = review(&open()?, &host)?;
    let ws = &first.workspace;
    out.emit(&first.summary, |_| {
        let gate = if first.share.pair_domains { "required" } else { "off" };
        format!(
            "{host}  ·  {} ({})\nCheckout: {:?}\nAccount UID: {}\nWorktree ID: {}\nLast run: {}\nShared hosts: {}\nDomain port: {}  ·  Browser approval: {gate}\n",
            ws.project_id.escape_debug(),
            ws.label.escape_debug(),
            ws.source,
            first.summary["uid"],
            ws.id.escape_debug(),
            first.session.generation,
            first.summary["shared_hosts"],
            first.summary["domain_port"],
        )
    })?;
    if out == Output::Json
        || !io::stdout().is_terminal()
        || !io::stdin().is_terminal()
        || !io::stderr().is_terminal()
    {
        return Ok(0);
    }
    let code = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let issued = Instant::now();
    eprint!(
        "This runs project commands as your OS user and shares the listed hosts. Type {code} within 60 seconds to start, or press Enter to cancel: "
    );
    io::stderr().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    ensure!(
        input.trim() == code && issued.elapsed() < Duration::from_secs(60),
        "cancelled or expired; nothing started"
    );
    let registry = open()?;
    // Serialize confirmations before resolving the project tool environment.
    // The detached launcher and child also check the reviewed predecessor under
    // their own locks so a racing ordinary up cannot supersede this decision.
    let _restart =
        parcela::state::private::Lock::acquire(&registry.runtime_path(ws).join("restart.lock"))?;
    let current = review(&registry, &host)?;
    ensure!(
        first.summary == current.summary
            && first.settings == current.settings
            && first.identity == current.identity
            && first.session.token == current.session.token
            && first.session.generation == current.session.generation
            && serde_json::to_value(&first.manifest)? == serde_json::to_value(&current.manifest)?,
        "bookmark target changed; review it again"
    );
    let result = start::start_pinned(
        &registry,
        ws,
        &first.manifest,
        &first.share,
        None,
        Some(&first.session),
    )?;
    out.emit(&result, |style| render::started(&result, style))?;
    Ok(0)
}
