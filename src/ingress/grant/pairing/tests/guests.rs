//! What outlives one publication: paired devices and approved browsers.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
struct Memory {
    paired: AtomicBool,
    known: Mutex<Vec<Known>>,
}

impl Guests for Memory {
    fn own(&self, peer: &str) -> bool {
        peer == "laptop" && self.paired.load(Ordering::Relaxed)
    }
    fn known(&self) -> Result<Vec<Known>> {
        Ok(self.known.lock().unwrap().clone())
    }
    fn remember(&self, browser: &Known) -> Result<()> {
        self.known.lock().unwrap().push(browser.clone());
        Ok(())
    }
    fn forget(&self, browser: &Known) -> Result<()> {
        self.known.lock().unwrap().retain(|b| b != browser);
        Ok(())
    }
}

fn start(memory: &Arc<Memory>) -> Result<Fixture> {
    let (tx, rx) = watch::channel(());
    let account = Uuid::new_v4();
    let registry = Reservation::new(account, rx);
    let lease = registry.bind(
        account,
        Publication {
            run: 1,
            revision: 1,
        },
        Arc::new(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 28173)),
        Access::Paired,
    )?;
    let grants = lease.live_grants()?.clone();
    Ok(Fixture {
        _listener: tx,
        grants,
        share: lease.pair_until_stopped(memory.clone())?,
    })
}

#[tokio::test(start_paused = true)]
async fn an_approved_browser_returns_at_the_next_start_until_it_is_revoked() -> Result<()> {
    let memory = Arc::new(Memory::default());
    let first = start(&memory)?;
    let (visitor, proof) = first.request();
    assert!(memory.known.lock().unwrap().is_empty());
    first.share.approve(visitor)?;
    let access = first_cookie(&first.result(&navigation(ENTER, Some(&proof)), "one"));
    assert_eq!(first.share.visitors()?[0].access_expires_in, None);
    drop(first);

    let second = start(&memory)?;
    let allowed = |f: &Fixture, peer| {
        f.grants
            .check(navigation("/", Some(&access)).headers(), peer)
            .is_some()
    };
    assert!(allowed(&second, "one"));
    // The credential alone is worth nothing on another device.
    assert!(!allowed(&second, "two"));
    let [known] = &second.share.visitors()?[..] else {
        panic!("one browser")
    };
    assert!(!known.own);
    second.share.revoke(known.id).await?;
    assert!(!allowed(&second, "one"));
    drop(second);
    assert!(!allowed(&start(&memory)?, "one"));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_paired_device_enters_without_approval_only_while_it_stays_paired() -> Result<()> {
    let memory = Arc::new(Memory::default());
    memory.paired.store(true, Ordering::Relaxed);
    let f = start(&memory)?;
    // Another device still has to ask.
    let _ = f.offer();
    let reply = f.result(&navigation("//other.example/page?x=1", None), "laptop");
    assert_eq!(reply.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        reply.headers()[header::LOCATION],
        format!("{ORIGIN}//other.example/page?x=1")
    );
    let access = first_cookie(&reply);
    let allowed = || {
        f.grants
            .check(navigation("/", Some(&access)).headers(), "laptop")
            .is_some()
    };
    assert!(allowed());
    let visitors = f.share.visitors()?;
    assert!(visitors.len() == 1 && visitors[0].own);
    assert!(f.share.revoke(visitors[0].id).await.is_err());
    // Pairing is the only record. Nothing is left to approve it later.
    assert!(memory.known.lock().unwrap().is_empty());
    for _ in 0..20 {
        let _ = f.result(&navigation("/", None), "laptop");
    }
    assert!(f.share.visitors()?.len() <= 8);

    memory.paired.store(false, Ordering::Relaxed);
    assert!(f.share.renew());
    assert!(!allowed() && f.share.visitors()?.is_empty());
    let reply = f.result(&navigation("/", None), "laptop");
    assert_eq!(reply.status(), StatusCode::FORBIDDEN);
    Ok(())
}
