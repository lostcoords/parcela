use super::*;
use crate::environment::logs;
use serde_json::json;
use std::fs;

fn until(mut check: impl FnMut() -> Result<bool>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check()? {
        ensure!(Instant::now() < deadline, "owner fixture timed out");
        thread::sleep(Duration::from_millis(15));
    }
    Ok(())
}

fn start_graph(state: &Path, document: &str) -> Result<(std::path::PathBuf, Supervisor)> {
    let source = state.join("checkout");
    fs::create_dir(&source)?;
    fs::write(source.join("parcela.yaml"), document)?;
    let item = Catalog::fixture(&state.join("catalog"))?.register(&source, None)?;
    let root = state.join(item.checkout.id.to_string());
    let nodes = native::plan(
        &Manifest::parse(document)?,
        &item.checkout.resource(),
        &root,
        &[],
        &BTreeMap::new(),
        &native::Inputs::default(),
        false,
    )?;
    let graph = Supervisor::new(nodes, &root)?;
    Ok((root, graph))
}

#[test]
fn readiness_timeout_keeps_the_last_probe_after_shutdown() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (root, mut graph) = start_graph(
        &dir.path().canonicalize()?,
        r#"version: 1
project: demo
services:
  worker:
    command: exec /bin/sleep 60
    healthcheck: echo PRIVATE >&2; exit 19
"#,
    )?;
    let lock = Lock::acquire(&root.join("owner.lock"))?;
    let mut report = Report::starting(Uuid::new_v4(), &lock)?;
    let expected = "worker: readiness check exited with code 19";
    until(|| {
        graph.tick(|state| report.save(&root, Some(state)))?;
        report.update_phase(&mut graph, false);
        Ok(graph.waiting() == [expected])
    })?;
    report.save(&root, Some(&graph))?;
    let starting = Report::load(&root, report.run)?.unwrap();
    assert_eq!(starting.phase, Phase::Starting);
    assert_eq!(starting.waiting, [expected]);
    assert_eq!(starting.reason(), None);
    assert!(report.update_phase(&mut graph, true));
    assert_eq!(report.phase, Phase::Stopping);
    until(|| {
        graph.tick(|state| report.save(&root, Some(state)))?;
        Ok(graph.finished().is_some())
    })?;
    report.save(&root, Some(&graph))?;
    let stopped = Report::load(&root, report.run)?.unwrap();
    assert!(stopped.displayable() && stopped.waiting.is_empty());
    assert_eq!(
        stopped.reason(),
        Some(format!("readiness_timeout: {expected}"))
    );
    Ok(())
}

#[test]
fn many_waiting_services_keep_a_bounded_timeout_reason() {
    let row = format!(
        "{}: readiness check returned HTTP 403 (expected 2xx)",
        "s".repeat(63)
    );
    let reason = readiness_timeout(&vec![row.clone(); 256]);
    assert!(reason.starts_with(&format!("readiness_timeout: {row}, ")));
    assert!(reason.ends_with(" more"));
    assert!(reason.len() <= MAX_ERROR_BYTES);
}

fn run_worker(exit: Option<i32>, sibling: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let state = dir.path().canonicalize()?;
    let source = state.join("checkout");
    let mut document = format!(
        r#"version: 1
project: demo
services:
  worker:
    command: |
      until test -f finish; do /bin/sleep 0.05; done
      exit {}
"#,
        exit.unwrap_or(0)
    );
    if sibling {
        document.push_str("  sibling: {command: 'exec /bin/sleep 60'}\n");
    }
    let (root, mut graph) = start_graph(&state, &document)?;
    let lock = Lock::acquire(&root.join("owner.lock"))?;
    let mut report = Report::starting(Uuid::new_v4(), &lock)?;
    until(|| {
        graph.tick(|state| report.save(&root, Some(state)))?;
        report.update_phase(&mut graph, false);
        Ok(report.phase == Phase::Ready)
    })?;
    if let Some(code) = exit {
        fs::write(source.join("finish"), "")?;
        until(|| {
            graph.tick(|_| Ok(()))?;
            report.update_phase(&mut graph, false);
            Ok(report.phase != Phase::Ready)
        })?;
        report.save(&root, Some(&graph))?;
        let saved = Report::load(&root, report.run)?.unwrap();
        assert!(saved.waiting.is_empty());
        let services = json!(saved.services());
        let worker = services
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "worker")
            .unwrap();
        assert_eq!(worker["exit_code"], code);
        if sibling {
            assert_eq!(saved.phase, Phase::Degraded);
            assert_eq!(worker["restartable"], true);
            assert!(saved.children["sibling"].identity.as_ref().unwrap().alive());
            assert!(saved.error.is_none());
        } else {
            assert_eq!(saved.phase, Phase::Stopping);
            assert_eq!(saved.error.is_some(), code != 0);
        }
        assert_eq!(
            saved.reason(),
            (code != 0).then(|| format!("worker exited with code {code}"))
        );
    }
    if sibling || exit.is_none() {
        report.phase = Phase::Stopping;
        graph.stop();
    }
    until(|| {
        graph.tick(|_| Ok(()))?;
        Ok(graph.finished().is_some())
    })?;
    let failed = exit == Some(7);
    let lines = logs::tail(&logs::directory(&root), "worker", 1)?;
    if failed {
        assert_eq!(lines, ["[parcela] worker exited with code 7"]);
    } else {
        assert!(
            !lines.iter().any(|line| line.contains("[parcela]")),
            "{lines:?}"
        );
    }
    assert_eq!(report.error.is_some(), failed && !sibling);
    Ok(())
}

#[test]
fn worker_exit_after_readiness_preserves_failed_and_clean_outcomes() -> Result<()> {
    run_worker(Some(7), false)?;
    run_worker(Some(0), false)?;
    run_worker(None, false)
}

#[test]
fn worker_failure_is_visible_until_a_healthy_sibling_is_stopped() -> Result<()> {
    run_worker(Some(7), true)
}
