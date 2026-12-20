//! Check operator names against the pinned device, never against a host
//! listener. Applications and reviews supply independent worker budgets.
use crate::ingress::lifetime::Deadline;
use anyhow::{Context, Result, ensure};
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio::{
    sync::{Semaphore, oneshot},
    time::timeout,
};

pub(crate) const TIMEOUT: Duration = Duration::from_secs(3);
pub(crate) const REFRESH: Duration = Duration::from_secs(5);
pub(crate) const MAX_AGE: Duration = Duration::from_secs(12);
pub(crate) const MAX_ANSWERS: usize = 16;

#[cfg(test)]
type Lookup = dyn Fn(&str) -> Vec<IpAddr> + Send + Sync;

#[derive(Default)]
pub(crate) struct Resolver {
    #[cfg(test)]
    pub(crate) lookup: Option<Arc<Lookup>>,
}

impl Resolver {
    pub(crate) fn verify(&self, name: &str, expected: &[IpAddr]) -> Result<()> {
        #[cfg(test)]
        let answers = self.lookup.as_ref().context("missing test DNS")?(name);
        #[cfg(not(test))]
        let answers: Vec<_> = {
            use std::net::ToSocketAddrs;
            // Absolute lookup avoids local search suffixes for split DNS.
            (format!("{name}."), 443)
                .to_socket_addrs()?
                .take(MAX_ANSWERS + 1)
                .map(|a| a.ip())
                .collect()
        };
        ensure!(
            (1..=MAX_ANSWERS).contains(&answers.len())
                && answers.iter().all(|ip| expected.contains(ip)),
            "private DNS does not match the device"
        );
        Ok(())
    }
}

/// The platform resolver cannot be cancelled. Keep both permits in the
/// blocking thread until it returns, even after timeout or withdrawal.
/// Only the async caller may use a timely result to update a binding.
pub(crate) async fn bounded<T: Send + 'static>(
    workers: &Arc<Semaphore>,
    account: Option<&Arc<Semaphore>>,
    verify: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let deadline = Deadline::after(TIMEOUT)?;
    let attempt = async {
        // Never occupy a shared worker while waiting for an account slot.
        let slot = match account {
            Some(limit) => Some(limit.clone().acquire_owned().await?),
            None => None,
        };
        let permit = workers.clone().acquire_owned().await?;
        ensure!(deadline.live(), "private DNS timed out");
        let (send, result) = oneshot::channel();
        std::thread::Builder::new()
            .name("private-dns".into())
            .spawn(move || {
                let _permits = (slot, permit);
                let _ = send.send(verify());
            })?;
        result.await?
    };
    let verified = timeout(TIMEOUT, attempt)
        .await
        .context("private DNS timed out")??;
    ensure!(deadline.live(), "late private DNS result");
    Ok(verified)
}
