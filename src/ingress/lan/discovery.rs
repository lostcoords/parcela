//! One Avahi group per active publication. A daemon failure ends the
//! grant. Never auto-rename a conflicting origin or retry on another link.
mod avahi;
use crate::ingress::{Access, Binding, Claim, Entry, Registry, lease::Route, lifetime::Deadline};
use anyhow::{Context, Result, ensure};
use std::{
    ffi::CString,
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Semaphore, oneshot},
    time::{sleep, timeout},
};

// A slow D-Bus call stays charged until its actual worker exits.
static WORKERS: Semaphore = Semaphore::const_new(64);
const WITHDRAWAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Default)]
enum Phase {
    #[default]
    Idle,
    Pending(Deadline),
    Ready(Deadline),
    Closed,
    Failed(&'static str),
}

#[derive(Default)]
pub(super) struct Status(Mutex<Phase>);

impl Status {
    fn get(&self) -> Phase {
        let mut phase = self.0.lock().expect("LAN publication");
        if let Phase::Pending(deadline) | Phase::Ready(deadline) = *phase
            && !deadline.live()
        {
            *phase = Phase::Failed("mdns_timeout");
        }
        *phase
    }

    pub(super) fn ready(&self) -> bool {
        matches!(self.get(), Phase::Ready(_))
    }
}

struct Job {
    registry: Registry,
    claim: Claim,
    status: Arc<Status>,
    original: Route,
    publication: Route,
}

impl Job {
    fn live(&self) -> bool {
        matches!(self.status.get(), Phase::Pending(_) | Phase::Ready(_))
            && self.original.active()
            && self.publication.active()
    }

    fn finish(&self, reason: Option<&'static str>) {
        let mut phase = self.status.0.lock().expect("LAN publication");
        if matches!(*phase, Phase::Pending(_) | Phase::Ready(_)) {
            *phase = reason.map_or(Phase::Closed, Phase::Failed);
        }
        drop(phase);
        // Match the reservation pointer too. A delayed worker cannot
        // withdraw a new grant for the same durable name.
        self.registry.forget_durable(&self.claim);
    }

    fn observe(&self, confirmed: bool) -> bool {
        if !self.live() {
            return false;
        }
        let mut phase = self.status.0.lock().expect("LAN publication");
        match (*phase, confirmed) {
            (Phase::Pending(_), false) => true,
            (Phase::Ready(_) | Phase::Pending(_), true) => {
                let Ok(deadline) = Deadline::after(Duration::from_secs(2)) else {
                    *phase = Phase::Failed("mdns_timeout");
                    return false;
                };
                *phase = Phase::Ready(deadline);
                true
            }
            (Phase::Ready(_), false) => {
                *phase = Phase::Failed("mdns_unavailable");
                false
            }
            _ => false,
        }
    }

    async fn monitor(self: Arc<Self>) {
        tokio::select! {
            _ = self.original.clone().revoked()=>{},
            _ = self.publication.clone().revoked()=>{},
            _ = async {
                while self.live() {sleep(Duration::from_millis(200)).await;}
            } => {}
        }
        self.finish(Some("binding_changed"));
    }
}

#[must_use = "dropping an advertisement revokes the LAN alias"]
pub struct Advertisement {
    job: Arc<Job>,
    done: oneshot::Receiver<Result<()>>,
    worker: std::sync::Weak<()>,
}

impl Advertisement {
    pub(super) fn start(
        index: u32,
        address: Ipv4Addr,
        registry: Registry,
        name: &str,
        entry: &Entry,
    ) -> Result<Self> {
        let Binding::Lan(target) = &entry.binding else {
            anyhow::bail!("expected LAN reservation")
        };
        let publication = entry
            .reservation
            .current()
            .filter(|r| r.grants.is_some())
            .context("expected a live paired publication")?;
        ensure!(target.original.active(), "local app unavailable");
        let permit = WORKERS.try_acquire().context("mdns_capacity")?;
        let job = Arc::new(Job {
            registry,
            claim: Claim {
                name: name.into(),
                purpose: Some(Access::Paired),
                id: entry.id,
                account: entry.account,
                reservation: Arc::downgrade(&entry.reservation),
            },
            status: target.status.clone(),
            original: target.original.clone(),
            publication,
        });
        let hostname = CString::new(name)?;
        {
            let mut phase = job.status.0.lock().expect("LAN publication");
            ensure!(
                matches!(*phase, Phase::Idle),
                "LAN publication already attempted"
            );
            *phase = Phase::Pending(Deadline::after(Duration::from_secs(8))?);
        }
        let (tx, done) = oneshot::channel();
        // The edge can outlive a timed-out withdrawal or a disconnected
        // agent. Keep the worker observable until its D-Bus client is freed.
        let running = Arc::new(());
        let lifetime = Arc::downgrade(&running);
        let worker = job.clone();
        let thread = std::thread::Builder::new()
            .name("parcela-mdns".into())
            .spawn(move || {
                let _permit = permit;
                let result = avahi::register_until(index, &hostname, address, &mut |up| {
                    Ok(worker.observe(up))
                });
                let reason = match &result {
                    Err(e) if e.is::<Conflict>() => "mdns_conflict",
                    _ => "mdns_unavailable",
                };
                worker.finish(Some(reason));
                drop(running);
                let _ = tx.send(result);
            });
        if let Err(e) = thread {
            job.finish(Some("mdns_unavailable"));
            return Err(e.into());
        }
        tokio::spawn(job.clone().monitor());
        Ok(Self {
            job,
            done,
            worker: lifetime,
        })
    }

    pub(crate) fn worker(&self) -> std::sync::Weak<()> {
        self.worker.clone()
    }
    pub fn ready(&self) -> bool {
        self.job.live() && self.job.status.ready()
    }
    pub fn live(&self) -> bool {
        self.job.live()
    }
    pub fn failure(&self) -> Option<&'static str> {
        match self.job.status.get() {
            Phase::Failed(reason) => Some(reason),
            _ => None,
        }
    }
    pub async fn withdraw(mut self) -> Result<()> {
        self.job.finish(None);
        timeout(WITHDRAWAL, &mut self.done)
            .await
            .context("mdns_withdrawal_pending")?
            .context("mdns_worker_stopped")?
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        self.job.finish(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_stalled_probe_or_heartbeat_invalidates_the_publication() {
        for phase in [Phase::Pending, Phase::Ready] {
            let deadline = Deadline::after(Duration::from_secs(2)).unwrap();
            let status = Status(Mutex::new(phase(deadline)));
            tokio::time::advance(Duration::from_secs(3)).await;
            assert!(!status.ready());
            assert!(matches!(status.get(), Phase::Failed("mdns_timeout")));
        }
    }
}

#[derive(Debug)]
pub(crate) struct Conflict;
impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("mDNS name conflict")
    }
}
impl std::error::Error for Conflict {}
