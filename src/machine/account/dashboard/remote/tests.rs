use super::*;
use crate::machine::control;
use std::{fs::Permissions, os::unix::fs::PermissionsExt};
use tokio::sync::Notify;

fn fixture(edge: Edge) -> Result<(tempfile::TempDir, Arc<Access>)> {
    // Only the wire peer is synthetic. No browser key or paired device exists
    // in the disposable store, even when the peer claims a valid binding.
    let root = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()?;
    let scope = Scope::new(
        Uuid::new_v4(),
        Uuid::new_v4(),
        "fixture",
        "tower.fixture.ts.net",
    )?;
    let account = Store::initialize(&root.path().canonicalize()?, scope.clone())?.connect(&[])?;
    let access = Arc::new(Access {
        owner: Weak::new(),
        edge,
        epoch: Uuid::new_v4(),
        scope,
        credentials: Mutex::new(Credentials {
            account,
            comparison: None,
            reviews: devices::Reviews::default(),
            sessions: HashMap::new(),
        }),
    });
    Ok((root, access))
}

#[tokio::test]
async fn handshake_loss_never_attaches_the_private_verifier() -> Result<()> {
    let (edge, server) = Edge::pair();
    let (_root, access) = fixture(edge)?;
    assert!(access.credentials()?.account.agent().invite().is_err());
    let (a, b) = UnixStream::pair()?;
    let (_account, broker) = control::Agent::pair();
    let agent = tokio::spawn(server.run(a, |_: Delivery| async { Reply::Denied }));
    let reconciling = Arc::new(Notify::new());
    let request = reconciling.clone();
    let peer = tokio::spawn(broker.run(b, move |check| {
        let request = request.clone();
        async move {
            assert!(matches!(check, Check::Reconcile(items) if items.is_empty()));
            request.notify_one();
            std::future::pending::<Answer>().await
        }
    }));
    let worker = access.clone();
    let opening = spawn_blocking(move || worker.boot());
    timeout(CHECK, reconciling.notified()).await?;
    peer.abort();
    assert!(opening.await?.is_err());
    assert!(agent.await?.is_err());
    assert!(access.credentials()?.account.agent().invite().is_err());
    Ok(())
}

#[tokio::test]
async fn a_queued_private_action_needs_both_the_live_channel_and_account_credential() -> Result<()>
{
    let (edge, server) = Edge::pair();
    let (_root, access) = fixture(edge)?;
    let binding = Binding::new(access.scope.clone(), "desktop", 17, [1; 32])?;
    let wrong = Binding::new(access.scope.clone(), "desktop", 17, [2; 32])?;

    let browser = browser::Browser::default();
    let (_, id) = browser.private_session(ipc::stamp()?)?;
    let session = |ticket| {
        browser::Session::Private(
            id.clone(),
            ActionSession {
                access: Arc::downgrade(&access),
                visitor: Visitor {
                    id: ticket,
                    node: "desktop".into(),
                    user: 17,
                    incarnation: 1,
                },
                binding: Box::new(binding.clone()),
            },
        )
    };
    let current = Uuid::new_v4();
    let changed = Uuid::new_v4();
    let waiting = Uuid::new_v4();
    let inflight = Arc::new(Notify::new());
    let received = inflight.clone();
    let (a, b) = UnixStream::pair()?;
    let (_account, broker) = control::Agent::pair();
    let agent = tokio::spawn(server.run(a, |_: Delivery| async { Reply::Denied }));
    let peer = tokio::spawn(broker.run(b, move |request| {
        let received = received.clone();
        let wrong = wrong.clone();
        async move {
            match request {
                Check::Verify { visitor, binding } if visitor == current => {
                    Answer::Confirmed(binding)
                }
                Check::Verify { visitor, .. } if visitor == changed => Answer::Confirmed(wrong),
                Check::Verify { visitor, .. } if visitor == waiting => {
                    received.notify_one();
                    std::future::pending().await
                }
                _ => Answer::Denied,
            }
        }
    }));

    let verified = session(current);
    verified.recheck().await?;
    assert!(browser.check(&verified).is_err());
    assert!(session(changed).recheck().await.is_err());
    assert!(session(Uuid::new_v4()).recheck().await.is_err());
    assert!(browser::Session::Local(id.clone()).recheck().await.is_err());
    let pending = session(waiting);
    let (result, ()) = tokio::join!(pending.recheck(), async {
        timeout(CHECK, inflight.notified()).await.unwrap();
        peer.abort();
    });
    assert!(result.is_err());
    assert!(agent.await?.is_err());
    assert!(verified.recheck().await.is_err());
    // A browser cookie surviving in memory alone must not enable a local
    // fallback after the channel disappears.
    assert!(browser.csrf(ipc::stamp()?, &id).is_some());
    assert!(browser.check(&verified).is_err());
    Ok(())
}
