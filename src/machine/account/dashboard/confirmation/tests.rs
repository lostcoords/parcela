use super::super::{Browser, browser};
use super::*;
use crate::{
    machine::account::{Target, operation::LaunchFrom},
    state::private,
};
use std::{fs, os::unix::fs::PermissionsExt};
use tempfile::TempDir;

struct Fixture {
    agent: Agent,
    catalog: Catalog,
    item: Item,
    _root: TempDir,
}

impl Fixture {
    fn new() -> Result<Self> {
        let root = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let state = root.path().canonicalize()?;
        let mut machine = policy::tests::fixture();
        let account = &mut machine.accounts[0];
        account.fixture_state = Some(state.clone());
        let mut catalog = Catalog::open(account, true)?;
        fs::write(
            state.join("parcela.yaml"),
            "version: 1\nproject: demo\nservices:\n  worker: {command: 'echo hello'}\n",
        )?;
        let item = catalog.register(&state, None)?;
        let agent = Agent::new(account.clone(), machine);
        Ok(Self {
            agent,
            catalog,
            item,
            _root: root,
        })
    }

    fn offer(&self, session: Session, command: Intent) -> Result<String> {
        self.agent.browser.offer(Pending {
            stamp: Stamp {
                session,
                issued: ipc::stamp()?,
                enrollment: self.agent.account.id,
                item: self.item.clone(),
                effect: command.effect(),
                inputs: None,
                teardown: None,
            },
            command,
            origin: None,
            publication: None,
            worktree_proof: None,
            removal: None,
        })
    }

    fn retire(&self, id: &str) -> Result<String> {
        self.offer(
            Session::Local(id.into()),
            Intent::Retire {
                digest: "reviewed".into(),
            },
        )
    }
}

fn login(browser: &Browser, previous: Option<&str>) -> Result<String> {
    let ticket = browser.ticket()?;
    let cookie = browser
        .exchange(ipc::stamp()?, &ticket, previous)
        .context("login failed")?;
    let mut headers = hyper::HeaderMap::new();
    headers.insert("cookie", cookie.split(';').next().unwrap().parse()?);
    browser::cookie(&headers).context("missing session")
}

#[tokio::test]
async fn a_changed_probe_or_input_invalidates_start_approval() -> Result<()> {
    let f = Fixture::new()?;
    let agent = &f.agent;
    let workspace = f.item.checkout.id;
    let path = f.item.checkout.source.join("parcela.yaml");
    let document = r#"version: 1
project: demo
env: {APP_MODE: mode-secret}
services:
  web: {command: bin/web, http: {healthcheck: /ready}}
"#;
    let digest = policy::digest(document.as_bytes());
    let inputs = catalog::runtime(&agent.account, workspace).join("environment.json");
    let id = login(&agent.browser, None)?;
    let session = || Session::Local(id.clone());
    let request = serde_json::to_vec(&json!({
        "revision": f.item.revision,
        "command": {"action":"up", "params":{"digest":digest}}
    }))?;
    // A variable name or value change invalidates the plan even though no
    // displayed command changed.
    for (before, after) in [("APP_MODE", "OTHER_MODE"), ("mode-secret", "edited")] {
        fs::write(&path, document.replace(before, after))?;
        let error = agent
            .prepare(workspace, session(), &request)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("plan_changed"));
    }
    fs::write(&path, document)?;
    for expected in ["environment_changed", "plan_changed"] {
        private::write_json(
            &inputs,
            &json!({"SESSION_KEY":"private-secret","APP_MODE":null}),
        )?;
        let review = agent.prepare(workspace, session(), &request).await?;
        assert_eq!(
            review["environment"],
            json!({"set":["SESSION_KEY"],"unset":["APP_MODE"]})
        );
        assert!(!review.to_string().contains("-secret"));
        let approval = review["approval"].as_str().unwrap();
        let pending = agent
            .browser
            .consume(session(), workspace, "up", approval)?;
        if expected == "environment_changed" {
            private::write_json(&inputs, &json!({"SESSION_KEY":"changed","APP_MODE":null}))?;
        } else {
            fs::write(&path, document.replace("/ready", "/health"))?;
        }
        let error = agent
            .start(
                &Target::Id(workspace),
                LaunchFrom::Dashboard(Box::new(pending.stamp), &digest),
            )
            .await
            .err()
            .context("stale approval allowed a start")?;
        assert!(error.to_string().contains(expected), "{error:#}");
        assert!(f.catalog.get(workspace)?.lease.is_none());
    }
    Ok(())
}

#[tokio::test]
async fn logout_after_consumption_cancels_queued_sharing_and_approval() -> Result<()> {
    let mut f = Fixture::new()?;
    let browser = &f.agent.browser;
    let workspace = f.item.checkout.id;
    let run = Uuid::new_v4();
    f.catalog.intent(workspace, run)?;
    f.item = f.catalog.get(workspace)?;
    for command in [
        Intent::Share {
            audience: Audience::Lan,
            run,
            service: "web".into(),
        },
        Intent::Visitor {
            run,
            share: Uuid::new_v4(),
            visitor: Uuid::new_v4(),
            decision: Decision::Approve,
        },
    ] {
        let id = login(browser, None)?;
        let action = command.name();
        let token = f.offer(Session::Local(id.clone()), command)?;
        let held = f.agent.publications.lock().await;
        let (consumed, waiting) = tokio::sync::oneshot::channel();
        let delayed = async {
            let pending = browser.consume(Session::Local(id.clone()), workspace, action, &token)?;
            consumed.send(()).unwrap();
            let _order = f.agent.publications.lock().await;
            pending.stamp.authorize(&f.agent, &mut f.catalog).await
        };
        let logout = async {
            waiting.await.unwrap();
            browser.logout(&id);
            drop(held);
        };
        let (result, _) = tokio::join!(delayed, logout);
        assert_eq!(result.unwrap_err().to_string(), "session expired");
        assert_eq!(f.catalog.get(workspace)?.revision, f.item.revision);
        assert!(
            browser
                .consume(Session::Local(id), workspace, action, &token)
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn expiry_and_login_rotation_cancel_already_consumed_actions() -> Result<()> {
    let mut f = Fixture::new()?;
    let browser = &f.agent.browser;
    let workspace = f.item.checkout.id;
    for rotate in [true, false] {
        let id = login(browser, None)?;
        let pending = browser.consume(
            Session::Local(id.clone()),
            workspace,
            "retire",
            &f.retire(&id)?,
        )?;
        if rotate {
            login(browser, Some(&id))?;
        } else {
            // Advance only this browser authority beyond the session deadline.
            assert!(browser.csrf(u64::MAX, &id).is_none());
        }
        assert!(
            pending
                .stamp
                .authorize(&f.agent, &mut f.catalog)
                .await
                .is_err()
        );
        assert_eq!(f.catalog.get(workspace)?.revision, f.item.revision);
    }
    Ok(())
}

#[tokio::test]
async fn local_confirmation_is_owner_bound_single_use_and_revision_fenced() -> Result<()> {
    let mut f = Fixture::new()?;
    let browser = &f.agent.browser;
    let workspace = f.item.checkout.id;
    let id = login(browser, None)?;
    let other = login(browser, None)?;
    let first = f.retire(&id)?;
    let stale = f.retire(&id)?;
    let consume = |user: &str, action, token| {
        browser.consume(Session::Local(user.into()), workspace, action, token)
    };
    assert!(consume(&other, "retire", &first).is_err());
    assert!(consume(&id, "down", &first).is_err());
    assert!(consume(&id, "delete_worktree", &first).is_err());
    let delete = f.offer(
        Session::Local(id.clone()),
        Intent::DeleteWorktree {
            digest: "reviewed".into(),
        },
    )?;
    assert!(consume(&other, "delete_worktree", &delete).is_err());
    assert!(consume(&id, "retire", &delete).is_err());
    let deleting = consume(&id, "delete_worktree", &delete)?;
    assert!(consume(&id, "delete_worktree", &delete).is_err());
    browser.logout(&other);
    let pending = consume(&id, "retire", &first)?;
    pending.stamp.authorize(&f.agent, &mut f.catalog).await?;
    assert!(consume(&id, "retire", &first).is_err());
    assert!(
        deleting
            .stamp
            .authorize(&f.agent, &mut f.catalog)
            .await
            .is_err()
    );
    let pending = consume(&id, "retire", &stale)?;
    assert!(
        pending
            .stamp
            .authorize(&f.agent, &mut f.catalog)
            .await
            .is_err()
    );
    assert_eq!(f.catalog.get(workspace)?.revision, f.item.revision + 1);
    Ok(())
}

#[tokio::test]
async fn unfinished_retirement_reserves_the_checkout_until_a_confirmed_retry() -> Result<()> {
    let mut f = Fixture::new()?;
    let id = login(&f.agent.browser, None)?;
    let workspace = f.item.checkout.id;
    let path = f.item.checkout.source.clone();
    assert!(f.catalog.retire(workspace).is_err());
    for retry in [false, true] {
        let token = f.retire(&id)?;
        let pending =
            f.agent
                .browser
                .consume(Session::Local(id.clone()), workspace, "retire", &token)?;
        assert_eq!(pending.stamp.item.retiring, retry);
        pending.stamp.authorize(&f.agent, &mut f.catalog).await?;
        f.item = f.catalog.get(workspace)?;
        assert!(f.item.retiring);
        assert!(f.catalog.register(&path, None).is_err());
        assert!(f.catalog.intent(workspace, Uuid::new_v4()).is_err());
        assert!(f.catalog.advance(workspace, f.item.revision).is_err());
        assert!(f.catalog.by_path(&path)?.is_some_and(|i| i == f.item));
    }
    f.catalog.retire(workspace)?;
    assert!(f.catalog.by_path(&path)?.is_none());
    assert_ne!(f.catalog.register(&path, None)?.checkout.id, workspace);
    Ok(())
}

#[test]
fn session_loss_at_the_sqlite_write_rolls_back_the_revision() -> Result<()> {
    let mut f = Fixture::new()?;
    let id = login(&f.agent.browser, None)?;
    let workspace = f.item.checkout.id;
    let value = f
        .catalog
        .try_advance_checked(workspace, f.item.revision, true, || {
            f.agent.browser.logout(&id);
            f.agent.browser.check_id(&id)?;
            Ok(())
        });
    assert_eq!(value.unwrap_err().to_string(), "session expired");
    assert!(f.catalog.get(workspace)? == f.item);
    Ok(())
}

#[tokio::test]
async fn a_waiting_writer_must_obtain_new_authority_after_contention() -> Result<()> {
    let mut f = Fixture::new()?;
    let id = login(&f.agent.browser, None)?;
    let workspace = f.item.checkout.id;
    let pending = f.agent.browser.consume(
        Session::Local(id.clone()),
        workspace,
        "retire",
        &f.retire(&id)?,
    )?;
    let writer = rusqlite::Connection::open(f._root.path().join("workspaces.sqlite3"))?;
    writer.execute_batch("BEGIN IMMEDIATE")?;
    let cancel = async {
        tokio::task::yield_now().await;
        f.agent.browser.logout(&id);
        writer.execute_batch("ROLLBACK").unwrap();
    };
    let (result, ()) = tokio::join!(pending.stamp.authorize(&f.agent, &mut f.catalog), cancel);
    assert_eq!(result.unwrap_err().to_string(), "session expired");
    assert_eq!(f.catalog.get(workspace)?.revision, f.item.revision);
    Ok(())
}
