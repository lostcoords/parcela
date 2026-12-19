use super::*;
use crate::environment::{logs, supervisor::Node};
use serde_json::json;
use std::{fs, path::PathBuf};

fn until(mut check: impl FnMut() -> Result<bool>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check()? {
        ensure!(Instant::now() < deadline, "owner fixture timed out");
        thread::sleep(Duration::from_millis(15));
    }
    Ok(())
}

fn plan_graph(state: &Path, document: &str) -> Result<(PathBuf, Vec<Node>)> {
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
    Ok((root, nodes))
}

fn start_graph(state: &Path, document: &str) -> Result<(PathBuf, Supervisor)> {
    let (root, nodes) = plan_graph(state, document)?;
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

#[test]
fn a_service_ended_by_its_stop_command_has_no_spontaneous_exit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (root, nodes) = plan_graph(
        &dir.path().canonicalize()?,
        r#"version: 1
project: demo
services:
  worker:
    command: until test -f finish; do /bin/sleep 0.02; done; exit 23
    stop: ': > finish; until test -f drained; do /bin/sleep 0.02; done'
"#,
    )?;
    let mut graph = Supervisor::new(nodes.clone(), &root)?;
    until(|| {
        graph.tick(|_| Ok(()))?;
        Ok(graph.waiting().is_empty())
    })?;
    graph.stop();
    until(|| {
        graph.tick(|_| Ok(()))?;
        Ok(graph.children()["worker"].exit.is_some())
    })?;
    let saved = serde_json::from_slice(&serde_json::to_vec(&graph.children())?)?;
    let recovered = Supervisor::adopt(nodes, &root, &saved);
    assert_eq!(
        recovered.list(),
        graph.list(),
        "stop command still draining"
    );
    fs::write(dir.path().join("checkout/drained"), "")?;
    until(|| {
        graph.tick(|_| Ok(()))?;
        Ok(graph.finished().is_some())
    })?;
    assert_eq!(graph.children()["worker"].exit, Some(23));
    let status = graph.list();
    let row = &status["services"][0];
    assert!(row.get("exit_code").is_none() && row.get("exit_issue").is_none());
    let lines = logs::tail(&logs::directory(&root), "worker", 20)?;
    assert!(
        !lines.iter().any(|line| line.contains("[parcela]")),
        "{lines:?}"
    );
    Ok(())
}

#[test]
fn an_adopted_worker_without_a_wait_status_is_terminal_across_recovery() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let state = dir.path().canonicalize()?;
    let (root, nodes) = plan_graph(
        &state,
        r#"version: 1
project: demo
services:
  worker:
    command: until test -f finish; do /bin/sleep 0.02; done; exit 23
  sibling: {command: 'exec /bin/sleep 60'}
"#,
    )?;
    let mut owner = Supervisor::new(nodes.clone(), &root)?;
    let lock = Lock::acquire(&root.join("owner.lock"))?;
    let mut report = Report::starting(Uuid::new_v4(), &lock)?;
    until(|| {
        owner.tick(|state| report.save(&root, Some(state)))?;
        report.update_phase(&mut owner, false);
        Ok(report.phase == Phase::Ready)
    })?;
    report.save(&root, Some(&owner))?;
    let mut adopted = Supervisor::adopt(nodes.clone(), &root, &report.children);
    adopted.tick(|_| Ok(()))?;
    assert!(adopted.waiting().is_empty());
    // Only the original parent can reap this child. The adopted task sees
    // it disappear and must not invent an exit code from the command.
    fs::write(state.join("checkout/finish"), "")?;
    until(|| {
        owner.tick(|_| Ok(()))?;
        Ok(owner.children()["worker"].exit == Some(23))
    })?;
    let reason = "worker exited without a recorded status";
    for _ in 0..2 {
        adopted.tick(|_| Ok(()))?;
        assert_eq!(adopted.failure(true).as_deref(), Some(reason));
        report.update_phase(&mut adopted, false);
        report.save(&root, Some(&adopted))?;
        let saved = Report::load(&root, report.run)?.unwrap();
        assert_eq!(saved.phase, Phase::Degraded);
        assert_eq!(saved.reason().as_deref(), Some(reason));
        assert!(saved.waiting.is_empty() && saved.error.is_none());
        let rows = json!(saved.services());
        let row = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "worker")
            .unwrap();
        assert_eq!(row["status"], "exited");
        assert_eq!(row["exit_issue"], "status_unavailable");
        assert!(row.get("exit_code").is_none());
        assert_eq!(row["restartable"], true);
        assert!(saved.children["sibling"].identity.as_ref().unwrap().alive());
        assert_eq!(saved.children["worker"].exit, None);
        adopted = Supervisor::adopt(nodes.clone(), &root, &saved.children);
    }
    assert_eq!(
        logs::tail(&logs::directory(&root), "worker", 1)?,
        [format!("[parcela] {reason}")]
    );
    owner.stop();
    until(|| {
        owner.tick(|_| Ok(()))?;
        Ok(owner.finished().is_some())
    })
}

#[test]
fn a_completed_worker_can_still_unblock_dependents_after_recovery() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let state = dir.path().canonicalize()?;
    let source = state.join("checkout");
    let (root, nodes) = plan_graph(
        &state,
        r#"version: 1
project: demo
services:
  worker:
    command: until test -f finish; do /bin/sleep 0.02; done
    healthcheck: 'true'
  slow:
    command: exec /bin/sleep 60
    healthcheck: test -f ready
  final:
    depends_on: [worker, slow]
    command: 'exit 0'
"#,
    )?;
    let mut graph = Supervisor::new(nodes.clone(), &root)?;
    until(|| {
        graph.tick(|_| Ok(()))?;
        Ok(!graph
            .waiting()
            .iter()
            .any(|line| line.starts_with("worker:")))
    })?;
    fs::write(source.join("finish"), "")?;
    until(|| {
        graph.tick(|_| Ok(()))?;
        Ok(graph.children()["worker"].exit == Some(0))
    })?;
    assert!(!graph.children().contains_key("final"));
    let saved = serde_json::from_slice(&serde_json::to_vec(&graph.children())?)?;
    let mut recovered = Supervisor::adopt(nodes, &root, &saved);
    recovered.tick(|_| Ok(()))?;
    assert!(
        recovered.failure(true).is_none(),
        "{:?}",
        recovered.failure(true)
    );
    assert!(!recovered.children().contains_key("final"));
    fs::write(source.join("ready"), "")?;
    until(|| {
        recovered.tick(|_| Ok(()))?;
        Ok(recovered
            .children()
            .get("final")
            .is_some_and(|child| child.exit == Some(0)))
    })?;
    assert!(recovered.waiting().is_empty());
    graph.stop();
    until(|| {
        graph.tick(|_| Ok(()))?;
        Ok(graph.finished().is_some())
    })
}

#[test]
fn clean_workers_keep_only_their_own_completed_check() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let state = dir.path().canonicalize()?;
    let (root, nodes) = plan_graph(
        &state,
        r#"version: 1
project: demo
services:
  worker:
    command: until test -f finish; do /bin/sleep 0.02; done
    healthcheck: test -f ready
  once: {command: 'exit 0'}
  sibling: {command: 'exec /bin/sleep 60'}
"#,
    )?;
    let source = state.join("checkout");
    fs::write(source.join("ready"), "")?;
    let mut graph = Supervisor::new(nodes.clone(), &root)?;
    until(|| {
        graph.tick(|_| Ok(()))?;
        Ok(graph.waiting().is_empty() && graph.children()["once"].exit == Some(0))
    })?;
    fs::write(source.join("finish"), "")?;
    until(|| {
        graph.tick(|_| Ok(()))?;
        Ok(graph.children()["worker"].exit == Some(0))
    })?;
    let saved = serde_json::from_slice(&serde_json::to_vec(&graph.children())?)?;
    let mut recovered = Supervisor::adopt(nodes, &root, &saved);
    recovered.tick(|_| Ok(()))?;
    assert!(recovered.waiting().is_empty());
    assert!(recovered.failure(false).is_none());
    // Starting the same service again must not reuse that completion.
    fs::remove_file(source.join("ready"))?;
    let mut restart = graph.prepare_restart("worker")?;
    assert!(
        graph
            .advance_registered(&mut restart, |_| Ok(()))?
            .is_none()
    );
    until(|| {
        graph.tick(|_| Ok(()))?;
        Ok(graph.children()["worker"].exit == Some(0))
    })?;
    assert!(graph.waiting().is_empty());
    assert_eq!(
        graph.failure(false).as_deref(),
        Some("worker exited with code 0 before its readiness check passed")
    );
    graph.stop();
    until(|| {
        graph.tick(|_| Ok(()))?;
        Ok(graph.finished().is_some())
    })
}
