use super::*;
use crate::{environment::logs, machine::policy};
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
        read("/hooks_teardown").await?["lines"],
        json!(["final hook"])
    );
    assert_eq!(
        read("/teardown").await?["lines"],
        json!(["previous service"])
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
    // Reject links before a read, even when the destination is private.
    std::os::unix::fs::symlink(other.join("worker.log"), dir.join("secret.log"))?;
    fs::hard_link(other.join("worker.log"), dir.join("duplicate.log"))?;
    assert!(read("/secret").await.is_err());
    assert!(read("/duplicate").await.is_err());
    fs::remove_file(dir.join("duplicate.log"))?;
    let stored = dir.with_file_name("stored");
    fs::rename(&dir, &stored)?;
    std::os::unix::fs::symlink(&other, &dir)?;
    assert!(read("").await.is_err());
    assert!(read("/worker").await.is_err());
    fs::remove_file(&dir)?;
    fs::rename(stored, &dir)?;
    let workspaces = state.join("workspaces");
    let backup = state.join("backup");
    fs::rename(&workspaces, &backup)?;
    std::os::unix::fs::symlink(&backup, &workspaces)?;
    assert!(read("").await.is_err());
    assert!(read("/worker").await.is_err());
    fs::remove_file(&workspaces)?;
    fs::rename(backup, workspaces)?;
    for i in 0..512 {
        logs::open(&dir, &format!("job-{i}"))?;
    }
    let choices = read("").await?;
    assert_eq!(choices["partial"], true);
    assert_eq!(choices["names"].as_array().unwrap().len(), 512);
    assert!(!choices.to_string().contains("worker"));
    let catalog = Catalog::open(&agent.account, true)?;
    let revision = catalog.get(id)?.revision;
    let selected = || {
        agent.clone().read(
            format!("/api/workspaces/{id}/at/{revision}/logs/worker"),
            String::new(),
        )
    };
    assert_eq!(selected().await?, read("/worker").await?);
    catalog.advance(id, revision)?;
    assert!(selected().await.is_err());
    let result = read("/worker").await?;
    assert_eq!(result["page"], 2);
    assert_eq!(result["pages"], 2);
    assert_eq!(result["continues_before"], true);
    assert!(result["newer"].is_null());
    let tail = result["lines"].as_array().unwrap();
    assert_eq!(tail.len(), 2);
    assert_eq!(
        tail[0].as_str().unwrap().len(),
        32 * 1024 - "\nfailed\n".len()
    );
    assert_eq!(tail[1], "failed");
    let cursor = result["older"].as_str().unwrap();
    logs::open(&dir, "worker")?.write_all(&b"next\n".repeat(250))?;
    let first = read(&format!("/worker/{cursor}")).await?;
    assert!(first["older"].is_null());
    assert_eq!(first["continues_after"], true);
    assert_eq!(
        first["lines"][0].as_str().unwrap().len() + tail[0].as_str().unwrap().len(),
        50_000
    );
    let next = first["newer"].as_str().unwrap();
    assert_eq!(read(&format!("/worker/{next}")).await?, result);
    let newest = read("/worker").await?;
    assert_eq!(newest["lines"].as_array().unwrap().len(), 252);
    assert_eq!(newest["lines"][251], "next");
    Ok(())
}

#[test]
fn log_history_preserves_utf8_and_rejects_replaced_or_truncated_pages() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?.join("state");
    private::directory(&root)?;
    fs::write(
        root.join("parcela.yaml"),
        "version: 1\nproject: demo\nservices:\n  worker: {command: 'echo hello'}\n",
    )?;
    let mut machine = policy::tests::fixture();
    let account = &mut machine.accounts[0];
    account.fixture_state = Some(root.clone());
    let item = Catalog::open(account, true)?.register(&root, None)?;
    let dir = logs::directory(&root);
    private::directory(&dir)?;
    let read = |target: &str| service_logs::read(&root, &item, Some(target));
    let mut web = logs::open(&dir, "web")?;
    let content = format!("{}\n{}\nlast", "界".repeat(40_000), "🦀\n".repeat(10_000));
    web.write_all(content.as_bytes())?;
    let mut page = read("web")?;
    let older = format!("web/{}", page["older"].as_str().unwrap());
    let mut parts = Vec::new();
    loop {
        let mut lines = page["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        if !parts.is_empty() && page["continues_after"] == false {
            lines.push('\n');
        }
        parts.push(lines);
        let Some(token) = page["older"].as_str() else {
            break;
        };
        page = read(&format!("web/{token}"))?;
    }
    assert!(parts.len() > 4);
    assert_eq!(parts.into_iter().rev().collect::<String>(), content);

    let mut duplicate = logs::open(&dir, "other")?;
    duplicate.write_all(content.as_bytes())?;
    assert!(read(&older.replace("web/", "other/")).is_err());
    fs::rename(dir.join("other.log"), dir.join("web.log"))?;
    assert!(read(&older).is_err());
    let cursor = format!("web/{}", read("web")?["older"].as_str().unwrap());
    duplicate.set_len(0)?;
    assert!(read(&cursor).is_err());
    duplicate.write_all(&vec![b'x'; content.len()])?;
    assert!(read(&cursor).is_err());
    for target in [
        "web/1-1-token",
        "web/0-0-00",
        "web/100-18446744073709551615-f",
        "web/../other",
        "web/1-0-",
    ] {
        assert!(read(target).is_err(), "{target}");
    }

    // Output can contain OSC clipboard sequences, invalid UTF-8 or
    // pathological amounts of ANSI. Every page must fit a private reply.
    let mut tty = logs::open(&dir, "tty")?;
    tty.write_all(b"\x1b]52;c;hidden\x07ok\x1b[2J\n\x1b[31mred\x1b[m\n")?;
    let output = read("tty")?;
    assert_eq!(output["lines"][0], "ok");
    assert_eq!(output["lines"][1], "\x1b[31mred\x1b[m\x1b[0m");
    for sequence in [b"\x1b[m\n".as_slice(), b"\xff", b"\n", b"\x00"] {
        tty.write_all(&sequence.repeat(50_000))?;
        assert!(serde_json::to_vec(&read("tty")?)?.len() < 250 * 1024);
    }
    Ok(())
}

#[test]
fn preferences_reject_unknown_colors_and_sharing_without_permission() -> Result<()> {
    let root = tempfile::tempdir()?;
    let state = root.path().canonicalize()?.join("state");
    private::directory(&state)?;
    let mut account = policy::tests::fixture().accounts.remove(0);
    account.fixture_state = Some(state);
    let prefs = |share_on_start, tone| Preferences {
        share_on_start,
        colors: [("shop".into(), tone)].into(),
    };
    assert!(!Preferences::load(&account)?.share_on_start);
    assert!(prefs(true, 0).save(&account, false).is_err());
    assert!(prefs(false, TONES).save(&account, true).is_err());
    assert!(!Preferences::load(&account)?.share_on_start);
    prefs(true, TONES - 1).save(&account, true)?;
    assert!(Preferences::load(&account)?.share_on_start);
    Ok(())
}
