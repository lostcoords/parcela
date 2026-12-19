use super::*;
use crate::machine::policy;
use std::{fs, io::Write, os::unix::fs::PermissionsExt};

#[tokio::test]
async fn dashboard_reads_only_the_selected_log_even_in_large_workspaces() -> Result<()> {
    let root = tempfile::tempdir()?;
    let state = root.path().canonicalize()?.join("state");
    private::directory(&state)?;
    let mut machine = policy::tests::fixture();
    let account = &mut machine.accounts[0];
    account.fixture_state = Some(state.clone());
    fs::write(
        state.join("parcela.yaml"),
        "version: 1\nproject: demo\nservices:\n  worker: {command: 'echo hello'}\n",
    )?;
    let id = Catalog::open(account, true)?
        .register(&state, None)?
        .checkout
        .id;
    let dir = logs::directory(&catalog::runtime(account, id));
    private::directory(&dir)?;
    let unregistered = Uuid::new_v4();
    let other = logs::directory(&catalog::runtime(account, unregistered));
    private::directory(&other)?;
    writeln!(logs::open(&other, "worker")?, "private")?;
    let agent = Arc::new(Agent::new(account.clone(), machine));
    for suffix in ["", "/worker"] {
        let path = format!("/api/workspaces/{unregistered}/logs{suffix}");
        assert!(agent.clone().read(path, String::new()).await.is_err());
    }
    let read = |suffix: &str| {
        agent
            .clone()
            .read(format!("/api/workspaces/{id}/logs{suffix}"), String::new())
    };
    assert_eq!(read("").await?, json!({"names":[],"partial":false}));
    writeln!(logs::open(&dir, "teardown")?, "previous service")?;
    writeln!(logs::open(&dir, "hooks_teardown")?, "final hook")?;
    writeln!(
        logs::open(&dir, "worker")?,
        "{}\nfailed",
        "x".repeat(50_000)
    )?;
    // A neighbor whose permissions forbid reading must not break the picker.
    logs::open(&dir, "web")?.set_permissions(fs::Permissions::from_mode(0o644))?;
    logs::open(&dir, "not_a_service")?;
    assert_eq!(
        read("").await?,
        json!({
            "names":["hooks_teardown","teardown","web","worker"],"partial":false
        })
    );
    assert_eq!(
        read("/hooks_teardown").await?,
        json!({"hooks_teardown":["final hook"]})
    );
    assert_eq!(
        read("/teardown").await?,
        json!({"teardown":["previous service"]})
    );
    for name in [
        "",
        "web",
        "missing",
        "not_a_service",
        "../worker",
        "worker/",
        "%77orker",
        "worker.log",
    ] {
        assert!(read(&format!("/{name}")).await.is_err(), "{name}");
    }
    for i in 0..512 {
        logs::open(&dir, &format!("job-{i}"))?;
    }
    let choices = read("").await?;
    assert_eq!(choices["partial"], true);
    assert_eq!(choices["names"].as_array().unwrap().len(), 512);
    assert!(!choices.to_string().contains("worker"));
    let result = read("/worker").await?;
    assert_eq!(result.as_object().unwrap().len(), 1);
    let tail = result["worker"].as_array().unwrap();
    assert_eq!(tail[0], "[earlier output truncated]");
    assert_eq!(
        tail[1].as_str().unwrap().len(),
        32 * 1024 - "\nfailed\n".len()
    );
    assert_eq!(tail[2], "failed");
    logs::open(&dir, "worker")?.write_all(&b"next\n".repeat(250))?;
    assert_eq!(read("/worker").await?, json!({"worker":vec!["next"; 200]}));
    Ok(())
}
