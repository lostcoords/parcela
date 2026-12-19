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

fn run_worker(exit: Option<i32>, sibling: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let state = dir.path().canonicalize()?;
    let source = state.join("checkout");
    fs::create_dir(&source)?;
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
    fs::write(source.join("parcela.yaml"), &document)?;
    let item = Catalog::fixture(&state.join("catalog"))?.register(&source, None)?;
    let root = state.join(item.checkout.id.to_string());
    let nodes = native::plan(
        &Manifest::parse(&document)?,
        &item.checkout.resource(),
        &root,
        &[],
        &BTreeMap::new(),
        &native::Inputs::default(),
        false,
    )?;
    let mut graph = Supervisor::new(nodes, &root)?;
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
