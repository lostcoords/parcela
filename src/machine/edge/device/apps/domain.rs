//! Fresh DNS evidence belongs to a single explicit domain grant. A late
//! answer can neither restore an expired grant nor affect its successor.
use crate::ingress::{lifetime::Deadline, tailnet::dns};
use anyhow::{Result, ensure};
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};
use tokio::sync::Semaphore;
use uuid::Uuid;

pub(super) const UNAVAILABLE: &str = "private_dns_unavailable";
const WORKER_LIMIT: usize = 8;
const PER_ACCOUNT: usize = WORKER_LIMIT / 2;
static WORKERS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(WORKER_LIMIT)));

// Grants and outstanding resolver threads keep the account budget alive
// across reconnects. Reclaim inactive accounts on the next grant.
fn account_workers(owner: Uuid) -> Arc<Semaphore> {
    static ACCOUNTS: LazyLock<Mutex<HashMap<Uuid, Weak<Semaphore>>>> =
        LazyLock::new(Default::default);
    let mut accounts = ACCOUNTS.lock().expect("app DNS accounts");
    accounts.retain(|_, budget| budget.strong_count() != 0);
    if let Some(workers) = accounts.get(&owner).and_then(Weak::upgrade) {
        return workers;
    }
    let workers = Arc::new(Semaphore::new(PER_ACCOUNT));
    accounts.insert(owner, Arc::downgrade(&workers));
    workers
}

enum Evidence {
    Pending,
    Verified(Deadline),
    Lost,
}

pub(in crate::machine::edge) struct Domain {
    name: String,
    device: Vec<IpAddr>,
    workers: Arc<Semaphore>,
    resolver: dns::Resolver,
    evidence: Mutex<Evidence>,
}

impl Domain {
    pub(super) fn new(owner: Uuid, name: &str, device: &[IpAddr]) -> Self {
        Self {
            name: name.into(),
            device: device.to_vec(),
            workers: account_workers(owner),
            resolver: dns::Resolver::default(),
            evidence: Mutex::new(Evidence::Pending),
        }
    }

    pub(in crate::machine::edge) fn current(&self) -> bool {
        matches!(*self.evidence.lock().expect("app DNS"), Evidence::Verified(until) if until.live())
    }

    pub(super) fn refresh_in(&self) -> Duration {
        let Evidence::Verified(until) = *self.evidence.lock().expect("app DNS") else {
            return Duration::ZERO;
        };
        // Measure from the previous lookup's start. Certificate loading and
        // device verification have already consumed part of the first lease.
        until
            .remaining()
            .saturating_sub(dns::MAX_AGE - dns::REFRESH)
    }

    pub(super) async fn refresh(self: &Arc<Self>) -> Result<()> {
        let until = Deadline::after(dns::MAX_AGE)?;
        let domain = self.clone();
        let result = dns::bounded(&WORKERS, Some(&self.workers), move || {
            domain.resolver.verify(&domain.name, &domain.device)
        })
        .await;
        let mut evidence = self.evidence.lock().expect("app DNS");
        let valid = match std::mem::replace(&mut *evidence, Evidence::Lost) {
            Evidence::Pending => true,
            Evidence::Verified(previous) => previous.live(),
            Evidence::Lost => false,
        };
        ensure!(valid && result.is_ok() && until.live(), UNAVAILABLE);
        *evidence = Evidence::Verified(until);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        sync::{Mutex as Gate, mpsc},
        task::JoinSet,
        time::{advance, pause, resume, timeout},
    };

    const NAME: &str = "app-abcdefghij.private.test";

    fn fixture(device: &[IpAddr], answers: Arc<Mutex<Vec<IpAddr>>>) -> Arc<Domain> {
        let mut domain = Domain::new(Uuid::new_v4(), NAME, device);
        domain.resolver.lookup = Some(Arc::new(move |name| {
            assert_eq!(name, NAME);
            answers.lock().unwrap().clone()
        }));
        Arc::new(domain)
    }

    fn delayed(
        owner: Uuid,
        ip: IpAddr,
        gate: Arc<Gate<()>>,
        started: mpsc::UnboundedSender<()>,
    ) -> Arc<Domain> {
        let mut domain = Domain::new(owner, NAME, &[ip]);
        domain.resolver.lookup = Some(Arc::new(move |_| {
            let _ = started.send(());
            let _guard = gate.blocking_lock();
            vec![ip]
        }));
        Arc::new(domain)
    }

    async fn elapse(duration: Duration) {
        pause();
        advance(duration).await;
        resume();
    }

    #[tokio::test]
    async fn slow_account_cannot_block_a_sibling_or_reset_its_limit_on_reconnect() -> Result<()> {
        let ip = "100.64.0.1".parse()?;
        let sibling = fixture(&[ip], Arc::new(Mutex::new(vec![ip])));
        sibling.refresh().await?;
        let owner = Uuid::new_v4();
        let gate = Arc::new(Gate::new(()));
        let held = gate.lock().await;
        let (started, mut ready) = mpsc::unbounded_channel();
        let mut checks = JoinSet::new();
        for _ in 0..WORKER_LIMIT {
            let grant = delayed(owner, ip, gate.clone(), started.clone());
            checks.spawn(async move { grant.refresh().await });
        }
        for _ in 0..PER_ACCOUNT {
            assert_eq!(timeout(dns::TIMEOUT, ready.recv()).await?, Some(()));
        }
        sibling.refresh().await?;
        elapse(dns::TIMEOUT + Duration::from_millis(1)).await;
        while let Some(result) = checks.join_next().await {
            assert_eq!(result?.unwrap_err().to_string(), UNAVAILABLE);
        }
        // Only the uncancellable resolver threads retain the old grants.
        let reconnect = Domain::new(owner, NAME, &[ip]);
        assert_eq!(reconnect.workers.available_permits(), 0);
        assert!(ready.is_empty());
        sibling.refresh().await?;
        drop(held);
        let _slots = timeout(
            dns::TIMEOUT,
            reconnect.workers.acquire_many(PER_ACCOUNT as u32),
        )
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn setup_time_counts_towards_the_first_refresh() -> Result<()> {
        let gate = Arc::new(Gate::new(()));
        let (started, mut ready) = mpsc::unbounded_channel();
        let grant = delayed(Uuid::new_v4(), "100.64.0.1".parse()?, gate.clone(), started);
        let delay = Duration::from_millis(2500);
        for attempt in 0..2 {
            if attempt == 1 {
                elapse(delay).await; // Certificate and device checks.
                assert_eq!(grant.refresh_in(), Duration::ZERO);
            }
            let held = gate.lock().await;
            let check = grant.clone();
            let task = tokio::spawn(async move { check.refresh().await });
            assert_eq!(timeout(dns::TIMEOUT, ready.recv()).await?, Some(()));
            elapse(delay).await;
            drop(held);
            task.await??;
            assert!(grant.current());
            assert!(!grant.refresh_in().is_zero());
        }
        elapse(dns::MAX_AGE - delay).await;
        assert!(!grant.current());
        Ok(())
    }

    #[tokio::test]
    async fn changed_or_missing_answers_end_only_the_matching_grant() -> Result<()> {
        let v4 = "100.64.0.1".parse()?;
        let v6 = "fd7a:115c:a1e0::1".parse()?;
        let stale = "100.64.0.2".parse()?;
        let device = [v4, v6];
        let sibling = fixture(&device, Arc::new(Mutex::new(vec![v6])));
        sibling.refresh().await?;
        for wrong in [
            vec![],
            vec![stale],
            vec![v6, stale],
            vec![v4; dns::MAX_ANSWERS + 1],
        ] {
            let answers = Arc::new(Mutex::new(wrong.clone()));
            let initial = fixture(&device, answers.clone());
            assert!(!initial.current());
            assert_eq!(
                initial.refresh().await.unwrap_err().to_string(),
                UNAVAILABLE
            );
            assert!(!initial.current());
            *answers.lock().unwrap() = device.to_vec();
            let grant = fixture(&device, answers.clone());
            grant.refresh().await?;
            assert!(grant.current());
            *answers.lock().unwrap() = wrong;
            assert!(grant.refresh().await.is_err());
            assert!(!grant.current() && sibling.current());
            *answers.lock().unwrap() = vec![v4];
            assert!(grant.refresh().await.is_err());
            assert!(!grant.current());
            fixture(&device, answers).refresh().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_missed_refresh_cannot_restore_stale_proof() -> Result<()> {
        let device = ["100.64.0.1".parse()?];
        let grant = fixture(&device, Arc::new(Mutex::new(device.to_vec())));
        grant.refresh().await?;
        elapse(dns::MAX_AGE).await;
        assert!(!grant.current());
        assert!(grant.refresh().await.is_err());
        assert!(!grant.current());
        Ok(())
    }
}
