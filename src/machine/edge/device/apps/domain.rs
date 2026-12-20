//! Fresh DNS evidence belongs to a single explicit domain grant. A late
//! answer can neither restore an expired grant nor affect its successor.
use crate::ingress::{lifetime::Deadline, tailnet::dns};
use anyhow::{Result, ensure};
use std::{
    net::IpAddr,
    sync::{Arc, LazyLock, Mutex},
};
use tokio::sync::Semaphore;

pub(super) const UNAVAILABLE: &str = "private_dns_unavailable";
static WORKERS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(8)));

enum Evidence {
    Pending,
    Verified(Deadline),
    Lost,
}

pub(in crate::machine::edge) struct Domain {
    name: String,
    device: Vec<IpAddr>,
    resolver: dns::Resolver,
    evidence: Mutex<Evidence>,
}

impl Domain {
    pub(super) fn new(name: &str, device: &[IpAddr]) -> Self {
        Self {
            name: name.into(),
            device: device.to_vec(),
            resolver: dns::Resolver::default(),
            evidence: Mutex::new(Evidence::Pending),
        }
    }

    pub(in crate::machine::edge) fn current(&self) -> bool {
        matches!(*self.evidence.lock().expect("app DNS"), Evidence::Verified(until) if until.live())
    }

    pub(super) async fn refresh(self: &Arc<Self>) -> Result<()> {
        let until = Deadline::after(dns::MAX_AGE)?;
        let domain = self.clone();
        let result = dns::bounded(&WORKERS, move || {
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
    use tokio::time::{advance, pause, resume};

    const NAME: &str = "app-abcdefghij.private.test";

    fn fixture(device: &[IpAddr], answers: Arc<Mutex<Vec<IpAddr>>>) -> Arc<Domain> {
        let mut domain = Domain::new(NAME, device);
        domain.resolver.lookup = Some(Arc::new(move |name| {
            assert_eq!(name, NAME);
            answers.lock().unwrap().clone()
        }));
        Arc::new(domain)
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
        pause();
        advance(dns::MAX_AGE).await;
        resume();
        assert!(!grant.current());
        assert!(grant.refresh().await.is_err());
        assert!(!grant.current());
        Ok(())
    }
}
