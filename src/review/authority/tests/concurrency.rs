//! Pause exactly one provider response. A second action must finish before
//! releasing it. A timeout fails the test instead of hanging on a lock.
use super::*;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

#[derive(PartialEq, Eq)]
enum Call {
    Exchange,
    Access,
    Pull,
}

struct Hold {
    call: Call,
    started: mpsc::Sender<()>,
    resume: mpsc::Receiver<()>,
}

#[derive(Default)]
struct Provider {
    hold: Mutex<Option<Hold>>,
    dismissed: AtomicBool,
}

const TIMEOUT: Duration = Duration::from_secs(3);

impl Provider {
    fn pause(&self, call: Call) -> Result<()> {
        let hold = self.hold.lock().unwrap().take_if(|h| h.call == call);
        if let Some(hold) = hold {
            hold.started.send(())?;
            hold.resume.recv_timeout(TIMEOUT)?;
        }
        Ok(())
    }

    fn stalled<T: Send>(
        &self,
        call: Call,
        slow: impl FnOnce() -> Result<T> + Send,
        concurrent: impl FnOnce() -> Result<()>,
    ) -> Result<Result<T>> {
        let (started, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        *self.hold.lock().unwrap() = Some(Hold {
            call,
            started,
            resume,
        });
        thread::scope(|scope| {
            let response = scope.spawn(slow);
            waiting.recv_timeout(TIMEOUT)?;
            let outcome = concurrent();
            release
                .send(())
                .context("concurrent action blocked on provider")?;
            outcome?;
            Ok(response.join().unwrap())
        })
    }
}

impl GitHub for Provider {
    type User = ();

    fn exchange(&self, request: Exchange<'_>) -> Result<()> {
        Fake::default().exchange(request)?;
        self.pause(Call::Exchange)
    }

    fn access(
        &self,
        user: &(),
        slug: &str,
        observe: Observer<'_>,
        _: Option<ReadLimit<'_>>,
    ) -> Result<Access> {
        let access = Fake::default().access(user, slug, observe, None)?;
        self.pause(Call::Access)?;
        Ok(access)
    }

    fn pull(
        &self,
        user: &(),
        slug: &str,
        number: u64,
        observe: Observer<'_>,
        _: Option<ReadLimit<'_>>,
    ) -> Result<Pull> {
        let mut pull = Fake::default().pull(user, slug, number, observe, None)?;
        if self.dismissed.load(Ordering::Relaxed) {
            pull.reviews[0].state = "DISMISSED".into();
        }
        self.pause(Call::Pull)?;
        Ok(pull)
    }
}

fn browser(auth: &Authority<Provider>) -> Result<BrowserState> {
    let (binding, url, _) = begin(auth, Uuid::new_v4());
    let login = auth.callback(binding.browser(), &url)?;
    Ok(BrowserState {
        peer: binding.peer,
        headers: headers(&login.set_cookie),
    })
}

fn launch(auth: &Authority<Provider>, b: &BrowserState) -> Result<Launch> {
    let offer = auth.inspect(b.browser(), 42, &inputs())?;
    let (_, mut launch) = auth.confirm(b.browser(), offer.operation, true, &inputs())?;
    auth.before_boot(&mut launch, b.peer, &inputs())?;
    auth.recheck(&mut launch, b.peer, &inputs())?;
    Ok(launch)
}

#[test]
fn renewal_does_not_wait_for_callback_inspection_or_inbox() -> Result<()> {
    let auth = Authority::new(policy(), Provider::default())?;
    let active = browser(&auth)?;
    let mut running = launch(&auth, &active)?;
    let mut renew = || auth.recheck(&mut running, active.peer, &inputs());
    let (pending, url, _) = begin(&auth, Uuid::new_v4());
    let callback = || auth.callback(pending.browser(), &url);
    let result = auth.client.stalled(Call::Exchange, callback, || {
        renew()?;
        assert!(callback().is_err());
        auth.expire_peer(pending.peer);
        Ok(())
    })?;
    assert!(result.is_err());
    let other = browser(&auth)?;
    auth.client.stalled(
        Call::Pull,
        || auth.inspect(other.browser(), 42, &inputs()),
        &mut renew,
    )??;
    let result = auth.client.stalled(
        Call::Access,
        || auth.authorize_inbox(other.browser()),
        || {
            renew()?;
            auth.logout(other.browser())
        },
    )?;
    assert!(result.is_err());
    assert!(running.live());
    Ok(())
}

#[test]
fn newer_actions_replace_an_in_flight_inspection_or_consent() -> Result<()> {
    let auth = Authority::new(policy(), Provider::default())?;
    let b = browser(&auth)?;
    let inspect = |pull| auth.inspect(b.browser(), pull, &inputs());
    let confirm = |id| auth.confirm(b.browser(), id, true, &inputs());
    let mut newer = None;
    let result = auth.client.stalled(
        Call::Pull,
        || inspect(42),
        || {
            newer = Some(inspect(43)?);
            Ok(())
        },
    )?;
    assert!(result.is_err());
    let old = newer.take().unwrap();
    let result = auth.client.stalled(
        Call::Pull,
        || confirm(old.operation),
        || {
            newer = Some(inspect(42)?);
            Ok(())
        },
    )?;
    assert!(result.is_err());
    confirm(newer.unwrap().operation)?;
    Ok(())
}

#[test]
fn logout_and_membership_loss_win_over_retained_credentials() -> Result<()> {
    let auth = Authority::new(policy(), Provider::default())?;
    let b = browser(&auth)?;
    let running = launch(&auth, &b)?;
    let result = auth.client.stalled(
        Call::Pull,
        || auth.inspect(b.browser(), 42, &inputs()),
        || {
            auth.logout(b.browser())?;
            assert!(!running.live());
            Ok(())
        },
    )?;
    assert!(result.is_err());
    let (pending, url, _) = begin(&auth, Uuid::new_v4());
    let result = auth.client.stalled(
        Call::Access,
        || auth.callback(pending.browser(), &url),
        || {
            auth.observe(Evidence::ReviewerLost(7));
            Ok(())
        },
    )?;
    assert!(result.is_err());
    assert!(auth.state().sessions.is_empty());
    Ok(())
}

#[test]
fn conflicting_reads_cannot_restore_an_older_approval() -> Result<()> {
    let auth = Authority::new(policy(), Provider::default())?;
    let a = browser(&auth)?;
    let b = browser(&auth)?;
    let running = launch(&auth, &a)?;
    let inspect = || auth.inspect(a.browser(), 42, &inputs());
    let result = auth.client.stalled(Call::Pull, inspect, || {
        auth.client.dismissed.store(true, Ordering::Relaxed);
        assert!(auth.inspect(b.browser(), 42, &inputs()).is_err());
        assert!(!running.live());
        auth.client.dismissed.store(false, Ordering::Relaxed);
        Ok(())
    })?;
    assert!(result.is_err());
    let result = auth.client.stalled(Call::Pull, inspect, || {
        let mut pr = Fake::default().pull(&(), "team/shop", 42, &|_| {}, None)?;
        pr.head = "d".repeat(40);
        auth.observe(Evidence::Pull(&pr));
        Ok(())
    })?;
    assert!(result.is_err());
    let result = auth.client.stalled(Call::Pull, inspect, || {
        auth.observe(Evidence::DefaultBranch("different"));
        auth.observe(Evidence::DefaultBranch("main"));
        Ok(())
    })?;
    assert!(result.is_err());
    inspect()?;
    Ok(())
}

#[test]
fn concurrent_callbacks_recheck_the_session_limit_and_exact_reviewer() -> Result<()> {
    let auth = Authority::new(policy(), Provider::default())?;
    let (first, url, _) = begin(&auth, Uuid::new_v4());
    auth.client.stalled(
        Call::Access,
        || auth.callback(first.browser(), &url),
        || {
            auth.observe(Evidence::ReviewerLost(9));
            Ok(())
        },
    )??;
    for _ in 1..31 {
        browser(&auth)?;
    }
    let (last, url, _) = begin(&auth, Uuid::new_v4());
    let result = auth.client.stalled(
        Call::Access,
        || auth.callback(last.browser(), &url),
        || {
            browser(&auth)?;
            Ok(())
        },
    )?;
    assert!(result.is_err());
    assert_eq!(auth.state().sessions.len(), 32);
    Ok(())
}
