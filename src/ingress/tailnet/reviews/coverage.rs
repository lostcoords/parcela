//! Operator coverage is a lease on an exact SNI in the device's own cache.
//! DNS and key reads run off the request path. A cancelled or late check can
//! only return verified material to a dropped receiver, never publish it.
#[cfg(test)]
mod fixture;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use fixture::TestOperator;

use super::{Claim, Reviewer, Reviews};
use crate::ingress::{
    issuer::{Certificate, Certificates, Operator, Scope, Slot},
    lifetime::Deadline,
};
use anyhow::{Context, Result, ensure};
use rustls::{RootCertStore, server::ResolvesServerCert};
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex, Weak, atomic::Ordering},
    time::Duration,
};
use tokio::{
    sync::oneshot,
    sync::{Semaphore, watch},
    time::{sleep, timeout},
};
use uuid::Uuid;
use x509_parser::extensions::GeneralName;

const TIMEOUT: Duration = Duration::from_secs(3);
const REFRESH: Duration = Duration::from_secs(5);
const MAX_AGE: Duration = Duration::from_secs(12);
const POLL: Duration = Duration::from_millis(200);
const WORKERS: usize = 8;
const MAX_ANSWERS: usize = 16;

pub(super) type Bindings = Mutex<HashMap<String, Weak<Binding>>>;

#[derive(Clone)]
pub struct Coverage(Arc<Policy>);

struct Policy {
    reviews: Reviews,
    certs: Arc<Certificates>,
    control: Operator,
    previews: Option<Operator>,
    roots: RootCertStore,
    // A deadline cannot interrupt a platform resolver or a blocked file
    // read. Keep the permit in that worker even if its caller goes away.
    workers: Arc<Semaphore>,
    #[cfg(test)]
    lookup: Option<Arc<TestDns>>,
}

#[cfg(test)]
type TestDns = dyn Fn(&str) -> Vec<IpAddr> + Send + Sync;

struct Preview {
    control: Arc<Binding>,
    reviewer: Uuid,
    claim: Claim,
}

pub(super) struct Binding {
    policy: Arc<Policy>,
    name: String,
    slot: Slot,
    preview: Option<Preview>,
    retired: watch::Receiver<()>,
    fresh: watch::Sender<Option<Deadline>>,
    pub(super) generation: u64,
}

#[must_use = "dropping coverage withdraws this certificate and its preview"]
pub struct CoverageLease(Arc<Binding>);

impl Reviews {
    /// Bind operator policy once, before accepting control traffic. Caller
    /// and TLS listener must refer to the same installation-owned cache.
    pub fn coverage(
        &self,
        certs: Arc<Certificates>,
        control: Operator,
        previews: Option<Operator>,
        roots: RootCertStore,
    ) -> Result<Coverage> {
        let resolver: Arc<dyn ResolvesServerCert> = certs.clone();
        ensure!(
            Arc::ptr_eq(&resolver, &self.0.tls.cert_resolver)
                && !roots.is_empty()
                && control.scope == Scope::Exact(self.0.control.clone())
                && previews.as_ref().map(|p| &p.scope)
                    == self.0.zone.clone().map(Scope::Children).as_ref(),
            "wrong review certificate policy"
        );
        ensure!(
            self.0.coverage.set(Bindings::default()).is_ok(),
            "review coverage already configured"
        );
        Ok(Coverage(Arc::new(Policy {
            reviews: self.clone(),
            certs,
            control,
            previews,
            roots,
            workers: Arc::new(Semaphore::new(WORKERS)),
            #[cfg(test)]
            lookup: None,
        })))
    }

    pub(super) fn covered(&self, name: &str) -> Result<Arc<Binding>> {
        let bindings = self.0.coverage.get().context("missing review coverage")?;
        let current = bindings
            .lock()
            .expect("review coverage")
            .get(name)
            .and_then(Weak::upgrade);
        current
            .filter(|binding| binding.active())
            .context("review coverage unavailable")
    }
}

impl Coverage {
    #[cfg(test)]
    pub(crate) fn with_test_dns(
        mut self,
        lookup: impl Fn(&str) -> Vec<IpAddr> + Send + Sync + 'static,
    ) -> Result<Self> {
        let policy = Arc::get_mut(&mut self.0).context("coverage already shared")?;
        ensure!(
            policy.reviews.control().ends_with(".test")
                && policy
                    .reviews
                    .0
                    .zone
                    .as_ref()
                    .is_none_or(|zone| zone.ends_with(".test")),
            "test DNS requires reserved names"
        );
        policy.lookup = Some(Arc::new(lookup));
        Ok(self)
    }

    pub async fn control(&self) -> Result<CoverageLease> {
        let ns = &self.0.reviews.0;
        self.bind(&ns.control, Uuid::new_v4(), None, ns.routes.stopped.clone())
            .await
    }

    pub async fn launch(
        &self,
        reviewer: &Reviewer,
        host: &str,
        run: Uuid,
    ) -> Result<CoverageLease> {
        let reviews = &self.0.reviews;
        let control = reviews.covered(reviews.control())?;
        ensure!(control.admits(reviewer), "wrong review peer");
        let claim = reviewer
            .approval
            .claims
            .lock()
            .expect("review claims")
            .iter()
            .find(|claim| claim.id == run && claim.name == host)
            .cloned()
            .context("wrong review launch")?;
        // Subscribe under the directory lock. Withdrawal must not slip
        // between matching the claim and registering the observer.
        let retired = {
            let names = reviews.0.routes.names.read().expect("route directory");
            names
                .entries
                .get(host)
                .filter(|entry| entry.owned_by(&claim))
                .context("retired review launch")?
                ._lifetime
                .subscribe()
        };
        let preview = Preview {
            control,
            reviewer: reviewer.id(),
            claim,
        };
        self.bind(host, run, Some(preview), retired).await
    }

    async fn bind(
        &self,
        name: &str,
        id: Uuid,
        preview: Option<Preview>,
        retired: watch::Receiver<()>,
    ) -> Result<CoverageLease> {
        let deadline = Deadline::after(MAX_AGE)?;
        let lease = CoverageLease(Arc::new(Binding {
            policy: self.0.clone(),
            name: name.into(),
            slot: self.0.certs.reserve(name, id)?,
            generation: self.0.reviews.0.generation.fetch_add(1, Ordering::Release) + 1,
            preview,
            retired,
            fresh: watch::channel(Some(deadline)).0,
        }));
        lease.0.refresh(true).await?;
        ensure!(lease.active(), "review coverage unavailable");
        lease
            .0
            .bindings()
            .lock()
            .expect("review coverage")
            .insert(name.into(), Arc::downgrade(&lease.0));

        // Either owner can close the lease. Aborting the worker is a loss
        // of evidence, including an abort before the first poll.
        let worker = CoverageLease(lease.0.clone());
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = worker.revoked() => {},
                _ = async {
                    loop {
                        sleep(REFRESH).await;
                        if worker.0.refresh(false).await.is_err() {
                            break;
                        }
                    }
                } => {},
            }
        });
        Ok(lease)
    }
}

impl Policy {
    fn addresses(&self, name: &str) -> Result<Vec<IpAddr>> {
        #[cfg(test)]
        {
            let lookup = self.lookup.as_ref().context("missing test DNS")?;
            Ok(lookup(name))
        }
        #[cfg(not(test))]
        {
            use std::net::ToSocketAddrs;
            // Absolute lookup avoids local search suffixes for split DNS.
            Ok((format!("{name}."), 443)
                .to_socket_addrs()?
                .take(MAX_ANSWERS + 1)
                .map(|a| a.ip())
                .collect())
        }
    }

    fn verify(&self, name: &str, id: Uuid, preview: bool) -> Result<Certificate> {
        let ns = &self.reviews.0;
        let answers = self.addresses(name)?;
        ensure!(
            (1..=MAX_ANSWERS).contains(&answers.len())
                && answers.iter().all(|ip| ns.ips.contains(ip)),
            "private review DNS unavailable"
        );
        let source = if preview {
            self.previews
                .as_ref()
                .context("review inbox is read-only")?
        } else {
            &self.control
        };
        let material = source.load(name, id, &self.roots, ns.tls.crypto_provider())?;
        if preview {
            // Scope::Children also permits an individual child certificate.
            // A review zone must be provisioned for fresh, unpredictable names.
            let key = material.key();
            let (_, leaf) = x509_parser::parse_x509_certificate(key.end_entity_cert()?.as_ref())
                .map_err(|_| anyhow::anyhow!("invalid preview certificate"))?;
            let san = leaf
                .subject_alternative_name()?
                .context("missing preview wildcard")?;
            let wildcard = format!("*.{}", ns.zone.as_deref().context("no preview zone")?);
            ensure!(
                san.value.general_names.as_slice() == [GeneralName::DNSName(&wildcard)],
                "expected only the preview wildcard"
            );
        }
        Ok(material)
    }
}

impl Binding {
    fn bindings(&self) -> &Bindings {
        self.policy
            .reviews
            .0
            .coverage
            .get()
            .expect("operator coverage configured")
    }

    fn current(&self) -> bool {
        self.fresh.borrow().is_some_and(Deadline::live)
            && matches!(self.retired.has_changed(), Ok(false))
            && self.preview.as_ref().is_none_or(|p| p.control.active())
    }

    pub(super) fn active(&self) -> bool {
        self.current() && self.slot.current().is_some()
    }

    fn admits(&self, reviewer: &Reviewer) -> bool {
        Arc::ptr_eq(&self.policy.reviews.0, &reviewer.reviews.0)
            && self
                .preview
                .as_ref()
                .is_none_or(|p| p.reviewer == reviewer.id())
            && reviewer.active()
            && self.active()
    }

    async fn refresh(&self, initial: bool) -> Result<()> {
        let current = || self.current() && (initial || self.slot.current().is_some());
        ensure!(current(), "review coverage closed");
        let deadline = Deadline::after(TIMEOUT)?;
        let fresh = Deadline::after(MAX_AGE)?;
        let permit = self.policy.workers.clone().try_acquire_owned()?;
        let policy = self.policy.clone();
        let name = self.name.clone();
        let id = self.slot.binding();
        let preview = self.preview.is_some();
        // libc DNS resolution has no cancellation primitive. A stuck
        // lookup holds one of the bounded permits but cannot pin the
        // Tokio runtime or publish after its one-shot receiver is gone.
        let (send, result) = oneshot::channel();
        std::thread::Builder::new()
            .name("review-dns".into())
            .spawn(move || {
                let _permit = permit;
                let _ = send.send(policy.verify(&name, id, preview));
            })?;
        let material = timeout(TIMEOUT, result)
            .await
            .context("review preflight timed out")???;
        ensure!(deadline.live() && current(), "late review preflight");
        self.slot.install(material)?;
        ensure!(
            self.fresh.send_if_modified(|state| {
                if state.is_some_and(Deadline::live) {
                    *state = Some(fresh);
                    true
                } else {
                    false
                }
            }),
            "review coverage expired"
        );
        Ok(())
    }

    async fn revoked(&self) {
        let mut fresh = self.fresh.subscribe();
        let mut retired = self.retired.clone();
        let parent = async {
            if let Some(preview) = &self.preview {
                let mut control = preview.control.fresh.subscribe();
                let _ = control.wait_for(Option::is_none).await;
            } else {
                std::future::pending().await
            }
        };
        tokio::pin!(parent);
        while self.active() {
            tokio::select! {
                _ = retired.changed() => return,
                _ = &mut parent => return,
                _ = fresh.changed() => {},
                _ = sleep(POLL) => {},
            }
        }
    }
}

pub(super) async fn lost(binding: Option<&Binding>) {
    match binding {
        Some(binding) => binding.revoked().await,
        None => std::future::pending().await,
    }
}

impl CoverageLease {
    pub fn name(&self) -> &str {
        &self.0.name
    }

    pub fn active(&self) -> bool {
        self.0.active()
    }

    pub fn admits(&self, reviewer: &Reviewer) -> bool {
        self.0.admits(reviewer)
    }

    pub async fn revoked(&self) {
        self.0.revoked().await
    }
}

impl Drop for CoverageLease {
    fn drop(&mut self) {
        self.close();
    }
}

impl CoverageLease {
    /// Withdrawal must not depend on the lifetime of a retained service handle.
    pub(crate) fn close(&self) {
        let binding = &self.0;
        if binding.fresh.send_replace(None).is_none() {
            return;
        }
        let mut names = binding.bindings().lock().expect("review coverage");
        if names
            .get(&binding.name)
            .is_some_and(|old| old.ptr_eq(&Arc::downgrade(binding)))
        {
            names.remove(&binding.name);
        }
        drop(names);
        if let Some(owner) = &binding.preview {
            binding.policy.reviews.0.routes.retire(&owner.claim);
        }
        binding.policy.certs.remove(&binding.slot);
    }
}
