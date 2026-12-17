//! A review of recent Parcela use. This cannot measure arbitrary API traffic or
//! in-app work, so only a separately selected preview can ever be stopped.
use super::{
    output::{Output, table},
    render,
};
use anyhow::{Context, Result, ensure};
use parcela::{
    environment::{lifecycle, record::Record},
    state::{
        host::Host,
        private::{self, Lock},
        registry::{Registry, Role, Session, SessionStatus, Workspace},
    },
};
use serde_json::json;
use std::{
    fs,
    path::Path,
    time::{Duration, SystemTime},
};

pub(super) fn interval(text: &str) -> Result<u64, String> {
    parse_interval(text, false)
}

/// Convert once at command entry so checkout creation, startup and setup
/// all count toward the same wall-time budget.
pub(super) fn expiry(text: &str) -> Result<u64, String> {
    let seconds = parse_interval(text, true)?;
    let now = parcela::proxy::opens::now_unix_ms();
    u64::try_from(now + u128::from(seconds) * 1000).map_err(|_| "duration too long".into())
}

fn parse_interval(text: &str, allow_seconds: bool) -> Result<u64, String> {
    let invalid = "use a positive duration such as 30m, 2h or 1d";
    let (digits, unit) = text
        .split_at_checked(text.len().saturating_sub(1))
        .ok_or(invalid)?;
    let factor = match unit {
        "s" if allow_seconds => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return Err(invalid.into()),
    };
    digits
        .parse::<u64>()
        .ok()
        .and_then(|count| count.checked_mul(factor))
        .filter(|v| *v > 0)
        .ok_or_else(|| invalid.into())
}

fn busy(path: &Path) -> Result<bool> {
    Ok(path.try_exists()? && private::Identity::read(path)?.locked(path)?)
}

fn assess(
    registry: &Registry,
    workspace: &Workspace,
    session: &Session,
    seconds: u64,
) -> Result<u64> {
    ensure!(workspace.role == Role::Preview, "primary checkout");
    ensure!(
        session.status == SessionStatus::Ready && session.generation == workspace.generation,
        "run is not ready or changed"
    );
    let runtime = registry.runtime_path(workspace);
    let record = Record::read(&runtime, session).context("unverified run")?;
    ensure!(record.share.is_empty(), "sharing enabled");
    ensure!(
        session.kind == "up"
            && !record.manifest.services.is_empty()
            && record.manifest.processes.len() == record.manifest.services.len()
            && record
                .manifest
                .processes
                .values()
                .all(|p| p.stop.is_none() && p.compose.is_none()),
        "worker, Compose, custom stop or literal command"
    );
    ensure!(Host::current()?.badge != Some(false), "widget disabled");
    let status = lifecycle::inventory_status(registry, workspace, Duration::from_secs(1))
        .context("owner unavailable")?;
    ensure!(
        status["state"] == "ready"
            && status["source_exists"] == true
            && status["live"]["route_published"] == true
            && status["recorded_session"]["generation"] == session.generation,
        "checkout or routes unavailable"
    );
    let marker = runtime.join("activity");
    let generation: i64 = private::read_json(&marker).context("activity unknown for this run")?;
    ensure!(
        generation == session.generation,
        "activity belongs to another run"
    );
    let mut latest = fs::symlink_metadata(marker)?.modified()?;
    for file in ["last-task.json", "opens.json"] {
        let path = runtime.join(file);
        match path.symlink_metadata() {
            Ok(m) => {
                ensure!(m.is_file(), "invalid activity record");
                latest = latest.max(m.modified()?);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    let age = SystemTime::now()
        .duration_since(latest)
        .context("clock changed")?
        .as_secs();
    ensure!(age >= seconds, "recent activity");
    Ok(age)
}

pub(super) fn review(state: &Path, seconds: u64, out: Output) -> Result<i32> {
    let mut candidates = Vec::new();
    let mut skipped = Vec::new();
    if let Some(registry) = Registry::open(state, false)? {
        for workspace in registry.list(None)? {
            let Some(session) = registry.session(&workspace.id)? else {
                continue;
            };
            if session.status == SessionStatus::Stopped {
                continue;
            }
            let runtime = registry.runtime_path(&workspace);
            let eligibility = (|| {
                ensure!(
                    !busy(&runtime.join("task.lock"))? && !busy(&runtime.join("restart.lock"))?,
                    "task or restart in progress"
                );
                assess(&registry, &workspace, &session, seconds)
            })();
            match eligibility {
                Ok(age) => candidates.push(json!({"workspace":workspace,"idle_seconds":age})),
                Err(error) => {
                    skipped.push(json!({"workspace":workspace,"reason":error.to_string()}))
                }
            }
        }
    }
    let report = json!({"threshold_seconds":seconds,"candidates":candidates,"skipped":skipped});
    out.emit(&report, |_| {
        let mut rows = Vec::new();
        for row in candidates.iter().chain(&skipped) {
            let workspace = &row["workspace"];
            let review = match row["idle_seconds"].as_u64() {
                Some(age) => format!("{}m since recorded use", age/60),
                None => format!("skip: {}", super::output::cell(&row["reason"])),
            };
            rows.push(vec![render::name(workspace), review, super::output::cell(&workspace["id"])]);
        }
        if rows.is_empty() { return "Nothing is running.\n".into(); }
        let mut text = table(&["ENVIRONMENT", "REVIEW", "ID"], &rows);
        if !candidates.is_empty() {
            text.push_str(&format!(
                "\nCheck for open tabs and API traffic first. To stop one preview, run parcela -w ID down --idle {}m\n",
                seconds / 60
            ));
        }
        text
    })?;
    Ok(0)
}

pub(super) fn stop(
    registry: &Registry,
    workspace: &Workspace,
    seconds: u64,
    out: Output,
) -> Result<i32> {
    let session = registry.session(&workspace.id)?.context("no active run")?;
    let runtime = registry.runtime_path(workspace);
    let _restart = Lock::acquire(&runtime.join("restart.lock"))?;
    let _task = Lock::acquire(&runtime.join("task.lock"))?;
    assess(registry, workspace, &session, seconds).context("idle stop refused")?;
    let result = lifecycle::down_run(registry, workspace, session)?;
    let name = render::name(&json!(workspace));
    out.emit(&result, |style| render::down(&result, &name, style))?;
    Ok(0)
}
