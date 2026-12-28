//! A private share holds the same local publication throughout verification,
//! TLS admission and withdrawal. No share is reconstructed on device restart.
mod domain;
pub(in crate::machine::edge) use domain::Domain;

use super::{Machine, Naming, Online, Service, refresh, roots};
use crate::ingress::{
    Claim, Registry,
    issuer::{Certificates, Operator, Slot, Status},
    tailnet::{self, App, Listener},
};
use anyhow::{Context, Result, bail, ensure};
use parcela_tsnet::{Device, Identity, Publication, Service as Definition};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};
use tokio::{
    sync::{oneshot, watch},
    task::spawn_blocking,
    time::{sleep, timeout},
};
use uuid::Uuid;

const PENDING: &str = "tailnet_withdrawal_pending";
const FAILED: &str = "tailnet_withdrawal_failed";

// The SDK can return an already active Service for an identical publish.
// Serialize by both binding and external name, including while a blocking
// call outlives its requester. An unconfirmed withdrawal fences the name.
#[derive(Default)]
pub(super) struct Book(Mutex<HashMap<Uuid, Registration>>);

#[derive(Clone, Copy)]
pub(in crate::machine::edge) struct Grant {
    pub owner: Uuid,
    pub run: Uuid,
    pub id: Uuid,
}

struct Registration {
    grant: Grant,
    name: String,
    withdrawing: bool,
    failed: bool,
}

struct Ticket {
    book: Arc<Book>,
    binding: Uuid,
    id: Uuid,
    uncertain: bool,
}

impl Book {
    /// Only after exclusive Device::open verifies the pinned installation,
    /// clears saved publications and confirms an empty advertisement set.
    pub(super) fn recovered(&self) {
        self.0.lock().expect("tailnet publications").clear();
    }

    fn acquire(self: &Arc<Self>, grant: Grant, binding: Uuid, name: &str) -> Result<Ticket> {
        let mut entries = self.0.lock().expect("tailnet publications");
        if let Some((_, existing)) = entries
            .iter()
            .find(|(id, r)| **id == binding || r.name == name)
        {
            bail!(if existing.failed { FAILED } else { PENDING });
        }
        entries.insert(
            binding,
            Registration {
                grant,
                name: name.into(),
                withdrawing: false,
                failed: false,
            },
        );
        Ok(Ticket {
            book: self.clone(),
            binding,
            id: grant.id,
            uncertain: false,
        })
    }
}

impl Ticket {
    async fn publish(
        &mut self,
        request: impl FnOnce() -> Result<Publication, parcela_tsnet::Error> + Send + 'static,
    ) -> Result<Publication> {
        self.uncertain = true;
        match spawn_blocking(request).await? {
            Ok(id) => Ok(id),
            Err(err) => {
                self.uncertain = matches!(
                    err.code(),
                    "publisher_failed" | "drain_pending" | "transport_protocol_error"
                );
                Err(err.into())
            }
        }
    }

    fn withdrawing(&self) {
        if let Some(entry) = self
            .book
            .0
            .lock()
            .expect("tailnet publications")
            .get_mut(&self.binding)
            .filter(|r| r.grant.id == self.id)
        {
            entry.withdrawing = true;
        }
    }

    fn confirm(&mut self, withdrawal: Result<(), parcela_tsnet::Error>) -> Result<()> {
        withdrawal.context(FAILED)?;
        self.uncertain = false;
        Ok(())
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut entries = self.book.0.lock().expect("tailnet publications");
        // A late destructor from an already reconciled device generation
        // has no authority over a newly issued grant for this same name.
        let Some(record) = entries
            .get_mut(&self.binding)
            .filter(|r| r.grant.id == self.id)
        else {
            return;
        };
        if self.uncertain {
            record.failed = true;
        } else {
            entries.remove(&self.binding);
        }
    }
}

enum Assignment {
    Service(Definition),
    Domain(Operator),
}

impl Assignment {
    fn for_app(machine: &Machine, owner: Uuid, hostname: &str) -> Result<Self> {
        let policy = machine.tailnet.as_ref().context("tailnet_not_permitted")?;
        ensure!(
            policy.apps.contains(&owner)
                && machine.accounts.iter().any(|a| a.id == owner && a.enabled),
            "tailnet_not_permitted"
        );
        match policy.names {
            Naming::Services => {
                let service = policy
                    .services
                    .get(hostname)
                    .filter(|s| s.owner == owner && s.sole_host == policy.device.node)
                    .context("service_approval_required")?;
                ensure!(
                    policy.acknowledge_public_ct,
                    "certificate_transparency_required"
                );
                Ok(Self::Service(Definition {
                    fqdn: hostname.into(),
                    ips: service.ips.clone(),
                    sole_host: service.sole_host.clone(),
                }))
            }
            Naming::Domains => {
                let (label, suffix) = hostname.split_once('.').context("unassigned_zone")?;
                crate::project::config::dns_label(label)?;
                let zone = policy
                    .zones
                    .get(&owner)
                    .filter(|zone| zone.suffix == suffix)
                    .context("unassigned_zone")?;
                Ok(Self::Domain(zone.operator(machine.edge_uid)))
            }
        }
    }
}

fn verify(expected: &Definition, observed: &Definition) -> Result<()> {
    ensure!(
        expected.fqdn == observed.fqdn
            && expected.ips == observed.ips
            && expected.sole_host == observed.sole_host,
        "binding_changed"
    );
    Ok(())
}

struct Admission {
    device: watch::Receiver<Weak<Online>>,
    listener: Arc<Listener>,
    app: App,
    certs: Arc<Certificates>,
    slot: Slot,
    alias: OnceLock<Claim>,
    domain: Option<Arc<Domain>>,
    short: Option<ShortName>,
}

struct ShortName {
    hostname: String,
    domain: Arc<Domain>,
    slot: Slot,
    claim: OnceLock<Claim>,
}

impl Admission {
    fn current(&self) -> bool {
        matches!(self.device.has_changed(), Ok(false))
            && self.device.borrow().strong_count() > 0
            && self.app.live()
    }

    fn retire(&self) {
        if let Some(short) = &self.short {
            if let Some(claim) = short.claim.get() {
                self.listener.release(claim);
            }
            self.certs.remove(&short.slot);
        }
        if let Some(claim) = self.alias.get() {
            self.listener.release(claim);
        }
        self.certs.remove(&self.slot);
    }

    async fn lost(&self) {
        let mut device = self.device.clone();
        while self.current()
            && (self.alias.get().is_none()
                || (self.slot.current().is_some()
                    && self.domain.as_ref().is_none_or(|d| d.current())))
        {
            tokio::select! {
                _ = device.changed() => return,
                _ = sleep(Duration::from_millis(200)) => {}
            }
        }
    }
}

#[must_use = "dropping the preparation closes the alias and withdraws the Service"]
pub(in crate::machine::edge) struct Prepared {
    admission: Arc<Admission>,
    _cancel: oneshot::Sender<()>,
}

impl Prepared {
    pub(in crate::machine::edge) fn claim(&self) -> &Claim {
        self.admission.alias.get().expect("prepared alias")
    }

    pub(in crate::machine::edge) fn domain(&self) -> Option<Arc<Domain>> {
        self.admission.domain.clone()
    }

    pub(in crate::machine::edge) fn readiness(
        &self,
    ) -> std::result::Result<Option<Status>, &'static str> {
        if !self.admission.current() {
            return Err("private_route_lost");
        }
        if let Some(domain) = &self.admission.domain {
            if !domain.current() {
                return Err(domain::UNAVAILABLE);
            }
            return match self.admission.slot.status() {
                status @ (Status::Ready { .. } | Status::RenewalPending { .. }) => Ok(Some(status)),
                _ => Err("private_certificate_unavailable"),
            };
        }
        self.admission
            .slot
            .current()
            .is_some()
            .then_some(None)
            .ok_or("private_route_lost")
    }

    pub(in crate::machine::edge) fn slot(&self) -> Slot {
        self.admission.slot.clone()
    }

    pub(in crate::machine::edge) fn short_url(&self) -> Option<String> {
        let short = self.admission.short.as_ref()?;
        (short.claim.get().is_some() && short.domain.current() && short.slot.current().is_some())
            .then(|| format!("https://{}", short.hostname))
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        self.admission.retire();
    }
}

// The worker owns the entire SDK transaction. Cancellation may discard the
// reply, but cannot discard an in-flight publish result or its activation ID.
struct Worker {
    ticket: Ticket,
    name: String,
    assignment: Assignment,
    admission: Arc<Admission>,
    device: Arc<Device>,
    expected: Identity,
    publication: Option<Publication>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Even if the task itself is aborted, a Prepared held by the
        // session must not keep admitting visitors.
        self.admission.retire();
    }
}

impl Worker {
    async fn verify(&self) -> Result<()> {
        let device = self.device.clone();
        let publication = self.publication;
        let check = spawn_blocking(move || {
            let id = device.status(publication)?;
            let service = publication.map(|p| device.service(p)).transpose()?;
            Ok::<_, anyhow::Error>((id, service))
        });
        let (id, service) = timeout(Duration::from_secs(3), check)
            .await
            .context("device_unavailable")???;
        ensure!(id == self.expected, "private_device_changed");
        match (&self.assignment, service) {
            (Assignment::Service(expected), Some(observed)) => verify(expected, &observed),
            (Assignment::Domain(_), None) => Ok(()),
            _ => bail!("binding_changed"),
        }
    }

    async fn certificate(&self) -> Result<()> {
        let slot = &self.admission.slot;
        match &self.assignment {
            Assignment::Service(_) => {
                refresh(self.device.clone(), slot.clone(), self.publication).await
            }
            Assignment::Domain(zone) => {
                let roots = roots();
                let provider = rustls::crypto::aws_lc_rs::default_provider();
                slot.load_operator(zone, &roots, &provider).await?;
                if let Some(short) = &self.admission.short {
                    short.slot.load_operator(zone, &roots, &provider).await?;
                }
                Ok(())
            }
        }
    }

    async fn install(&self) -> Result<()> {
        self.verify().await?;
        if let Some(domain) = &self.admission.domain {
            domain.refresh().await?;
        }
        if let Some(short) = &self.admission.short {
            short.domain.refresh().await?;
        }
        self.certificate()
            .await
            .context("private_certificate_unavailable")?;
        self.verify().await?;
        ensure!(
            self.admission.domain.as_ref().is_none_or(|d| d.current()),
            domain::UNAVAILABLE
        );
        ensure!(
            self.admission.current() && self.admission.slot.current().is_some(),
            "binding_changed"
        );
        let service = self.publication.map(|p| tailnet::Service {
            publication: p.id(),
            ips: match &self.assignment {
                Assignment::Service(definition) => definition.ips.clone(),
                Assignment::Domain(_) => unreachable!("domain Service"),
            },
        });
        let claim = self
            .admission
            .listener
            .alias(&self.name, &self.admission.app, service)?;
        if let Some(short) = &self.admission.short {
            let domain = short.domain.clone();
            let slot = short.slot.clone();
            let redirect = self.admission.listener.short_redirect(
                &short.hostname,
                &self.admission.app,
                &claim,
                Arc::new(move || domain.current() && slot.current().is_some()),
            );
            match redirect {
                Ok(redirect) => assert!(short.claim.set(redirect).is_ok()),
                Err(error) => {
                    self.admission.listener.release(&claim);
                    return Err(error);
                }
            }
        }
        self.admission
            .alias
            .set(claim)
            .ok()
            .expect("single installation");
        Ok(())
    }

    async fn start(&mut self, ready: &mut oneshot::Sender<Result<Prepared>>) -> Result<()> {
        ensure!(
            !ready.is_closed() && self.admission.current(),
            "binding_changed"
        );
        if let Assignment::Service(service) = &self.assignment {
            let device = self.device.clone();
            let service = service.clone();
            self.publication = Some(
                self.ticket
                    .publish(move || device.publish(&service))
                    .await?,
            );
        }
        tokio::select! {
            biased;
            _ = ready.closed() => bail!("request_cancelled"),
            _ = self.admission.lost() => bail!("binding_changed"),
            result = self.install() => result,
        }
    }

    async fn monitor(&self) -> Result<()> {
        loop {
            if let Some(domain) = &self.admission.domain {
                sleep(domain.refresh_in()).await;
                let refresh_short = async {
                    if let Some(short) = &self.admission.short
                        && short.domain.current()
                    {
                        let _ = short.domain.refresh().await;
                    }
                };
                tokio::join!(domain.refresh(), refresh_short).0?;
            } else {
                sleep(Duration::from_secs(2)).await;
                self.verify().await?;
            }
        }
    }

    async fn renew(&self) {
        loop {
            sleep(Duration::from_secs(30)).await;
            // Also detect an operator replacement before normal renewal.
            if matches!(self.assignment, Assignment::Domain(_)) || self.admission.slot.renewal_due()
            {
                // Slot only retains an unexpired chain for this assignment.
                // Admission::lost closes the alias on loss of that evidence.
                let _ = self.certificate().await;
            }
        }
    }

    async fn finish(mut self) -> Result<()> {
        self.admission.retire();
        self.ticket.withdrawing();
        spawn_blocking(move || {
            if let Some(id) = self.publication {
                self.ticket.confirm(self.device.withdraw(id))?;
            }
            drop(self);
            Ok(())
        })
        .await
        .context(FAILED)?
    }

    async fn run(mut self, mut ready: oneshot::Sender<Result<Prepared>>) {
        if let Err(error) = self.start(&mut ready).await {
            let cleanup = self.finish().await;
            let _ = ready.send(Err(cleanup.err().unwrap_or(error)));
            return;
        }
        let (cancel, stopped) = oneshot::channel();
        let _ = ready.send(Ok(Prepared {
            admission: self.admission.clone(),
            _cancel: cancel,
        }));
        tokio::select! {
            biased;
            _ = stopped => {},
            _ = self.admission.lost() => {},
            _ = self.monitor() => {},
            _ = self.renew() => {},
        }
        // The worker owns the ticket until withdrawal is observed. Its
        // drop records uncertainty even if the agent has disappeared.
        let _ = self.finish().await;
    }
}

impl Service {
    pub(in crate::machine::edge) fn unresolved(
        &self,
        owner: Uuid,
    ) -> std::collections::BTreeMap<String, String> {
        let entries = self.apps.0.lock().expect("tailnet publications");
        entries
            .values()
            .filter(|entry| entry.grant.owner == owner && (entry.failed || entry.withdrawing))
            .map(|entry| {
                (
                    entry.name.clone(),
                    if entry.failed { FAILED } else { PENDING }.to_owned(),
                )
            })
            .collect()
    }

    pub(in crate::machine::edge) fn require_idle(&self, binding: Uuid) -> Result<()> {
        let entries = self.apps.0.lock().expect("tailnet publications");
        if let Some(entry) = entries.get(&binding) {
            bail!(if entry.failed { FAILED } else { PENDING });
        }
        Ok(())
    }

    pub(in crate::machine::edge) fn drained(
        &self,
        owner: Uuid,
        run: Uuid,
        id: Option<Uuid>,
    ) -> Result<()> {
        let entries = self.apps.0.lock().expect("tailnet publications");
        let mut pending = false;
        for entry in entries.values().filter(|r| {
            r.grant.owner == owner && r.grant.run == run && id.is_none_or(|id| r.grant.id == id)
        }) {
            ensure!(!entry.failed, FAILED);
            pending = true;
        }
        ensure!(!pending, PENDING);
        Ok(())
    }

    // Acquire and fence the exact reservation synchronously. The worker
    // does all SDK I/O. Its receiver belongs to the live account session.
    pub(in crate::machine::edge) fn prepare(
        &self,
        machine: &Machine,
        grant: Grant,
        binding: Uuid,
        hostname: String,
        registry: &Registry,
        local: &Claim,
    ) -> Result<oneshot::Receiver<Result<Prepared>>> {
        let owner = grant.owner;
        let assignment = Assignment::for_app(machine, owner, &hostname)?;
        self.require_idle(binding)?;
        let app = App::pin(registry, local, owner, binding)?;
        let generation = self.online.subscribe();
        let online = generation
            .borrow()
            .upgrade()
            .context("device_unavailable")?;
        ensure!(
            online.installation == machine.id && machine.tailnet.as_ref() == Some(&online.policy),
            "policy_changed"
        );
        let ticket = self.apps.acquire(grant, binding, &hostname)?;
        let slot = online.certs.reserve(&hostname, binding)?;
        let short = online
            .policy
            .zones
            .get(&owner)
            .and_then(|zone| zone.short_name(&hostname));
        let short = match short {
            Some(hostname) => match online.certs.reserve(&hostname, binding) {
                Ok(short_slot) => Some(ShortName {
                    domain: Arc::new(Domain::new(owner, &hostname, &online.policy.device.ips)),
                    hostname,
                    slot: short_slot,
                    claim: OnceLock::new(),
                }),
                Err(error) => {
                    online.certs.remove(&slot);
                    return Err(error);
                }
            },
            None => None,
        };
        let domain = matches!(assignment, Assignment::Domain(_))
            .then(|| Arc::new(Domain::new(owner, &hostname, &online.policy.device.ips)));
        let worker = Worker {
            assignment,
            name: hostname,
            ticket,
            admission: Arc::new(Admission {
                app,
                device: generation,
                listener: online.listener.clone(),
                certs: online.certs.clone(),
                slot,
                alias: OnceLock::new(),
                domain,
                short,
            }),
            device: online.device.clone(),
            expected: online.policy.device.clone(),
            publication: None,
        };
        drop(online);
        let (ready, reply) = oneshot::channel();
        tokio::spawn(worker.run(ready));
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::policy::{Tailnet, Zone, tests::fixture};

    const HOST: &str = "app-abcdefghij.tail-test.ts.net";

    fn machine() -> Machine {
        let mut machine = fixture();
        let owner = machine.accounts[0].id;
        let policy = serde_json::json!({
            "name":"parcela-aaaaaaaaaaaaaaaa",
            "device":{
                "node":"device", "tailnet":"private", "ips":["100.64.0.1"],
                "fqdn":"parcela-aaaaaaaaaaaaaaaa.tail-test.ts.net"
            },
            "names":"services", "acknowledge_public_ct":true,
            "dashboard":{}, "apps":[owner], "zones":{},
            "services":{(HOST):{"owner":owner,"ips":["100.64.0.2"],"sole_host":"device"}},
        });
        machine.tailnet = Some(serde_json::from_value::<Tailnet>(policy).unwrap());
        machine.validate().unwrap();
        machine
    }

    #[test]
    fn exact_assignment_and_independent_status_required() {
        let mut m = machine();
        let owner = m.accounts[0].id;
        let assigned = |m: &Machine| Assignment::for_app(m, owner, HOST);
        let Assignment::Service(expected) = assigned(&m).unwrap() else {
            panic!()
        };
        verify(&expected, &expected).unwrap();
        for field in ["host", "fqdn", "vip"] {
            let mut observed = expected.clone();
            match field {
                "host" => observed.sole_host = "other".into(),
                "fqdn" => observed.fqdn = "app-zzzzzzzzzz.tail-test.ts.net".into(),
                _ => observed.ips = vec!["100.64.0.3".parse().unwrap()],
            }
            assert!(verify(&expected, &observed).is_err());
        }
        assert!(Assignment::for_app(&m, Uuid::new_v4(), HOST).is_err());
        assert!(Assignment::for_app(&m, owner, "app-zzzzzzzzzz.tail-test.ts.net").is_err());
        m.accounts[0].enabled = false;
        assert!(assigned(&m).is_err());
        m.accounts[0].enabled = true;
        m.tailnet
            .as_mut()
            .unwrap()
            .services
            .get_mut(HOST)
            .unwrap()
            .sole_host = "other".into();
        assert!(assigned(&m).is_err());
    }

    #[test]
    fn domain_requires_one_label_in_the_owners_zone() {
        let mut m = machine();
        let owner = m.accounts[0].id;
        let policy = m.tailnet.as_mut().unwrap();
        policy.names = Naming::Domains;
        policy.services.clear();
        policy.acknowledge_public_ct = false;
        let dir = std::path::Path::new(crate::machine::policy::EDGE_STATE)
            .join("certificates/dev.example");
        policy.zones.insert(
            owner,
            Zone {
                aliases: Default::default(),
                suffix: "dev.example".into(),
                certificate: dir.join("chain.pem"),
                key: dir.join("key.pem"),
            },
        );
        m.validate().unwrap();
        let Assignment::Domain(zone) = Assignment::for_app(&m, owner, "one.dev.example").unwrap()
        else {
            panic!()
        };
        assert_eq!(zone.owner_uid, m.edge_uid);
        for wrong in [
            "*.dev.example",
            "one.other.example",
            "nested.one.dev.example",
            "dev.example",
            HOST,
        ] {
            assert!(Assignment::for_app(&m, owner, wrong).is_err());
        }
    }

    fn grant(owner: Uuid) -> Grant {
        Grant {
            owner,
            run: Uuid::from_u128(9),
            id: Uuid::from_u128(10),
        }
    }

    #[test]
    fn pending_and_failed_withdrawals_fence_the_name_and_binding() {
        let service = Service::default();
        let owner = Uuid::new_v4();
        let other = Uuid::new_v4();
        let binding = Uuid::new_v4();
        let ticket = service.apps.acquire(grant(owner), binding, HOST).unwrap();
        assert_eq!(
            service.require_idle(binding).unwrap_err().to_string(),
            PENDING
        );
        service.require_idle(Uuid::new_v4()).unwrap();
        assert!(
            service
                .apps
                .acquire(grant(other), Uuid::new_v4(), HOST)
                .is_err()
        );
        assert!(
            service
                .apps
                .acquire(grant(owner), binding, "new.example")
                .is_err()
        );
        assert_eq!(
            service
                .drained(owner, grant(owner).run, None)
                .unwrap_err()
                .to_string(),
            PENDING
        );
        service.drained(other, grant(owner).run, None).unwrap();
        service
            .drained(owner, grant(owner).run, Some(Uuid::new_v4()))
            .unwrap();
        service.drained(owner, Uuid::new_v4(), None).unwrap();
        assert!(
            service
                .drained(owner, grant(owner).run, Some(grant(owner).id))
                .is_err()
        );
        drop(ticket);
        service.require_idle(binding).unwrap();
        service.drained(owner, grant(owner).run, None).unwrap();
        let mut ticket = service.apps.acquire(grant(owner), binding, HOST).unwrap();
        ticket.uncertain = true;
        drop(ticket);
        assert_eq!(
            service.require_idle(binding).unwrap_err().to_string(),
            FAILED
        );
        assert_eq!(
            service
                .drained(owner, grant(owner).run, None)
                .unwrap_err()
                .to_string(),
            FAILED
        );
        assert!(
            service
                .apps
                .acquire(grant(other), Uuid::new_v4(), HOST)
                .is_err()
        );
        assert!(
            service
                .apps
                .acquire(grant(owner), binding, "new.example")
                .is_err()
        );
        service
            .apps
            .acquire(grant(other), Uuid::new_v4(), "other.example")
            .unwrap();
    }

    #[test]
    fn verified_device_recovery_releases_failures_but_rejects_late_results() {
        let service = Service::default();
        let owner = Uuid::new_v4();
        let binding = Uuid::new_v4();
        let mut failed = service.apps.acquire(grant(owner), binding, HOST).unwrap();
        assert!(service.unresolved(owner).is_empty());
        failed.withdrawing();
        assert_eq!(service.unresolved(owner)[HOST], PENDING);
        failed.uncertain = true;
        drop(failed);
        assert_eq!(service.unresolved(owner)[HOST], FAILED);
        assert!(service.unresolved(Uuid::new_v4()).is_empty());
        assert!(service.require_idle(binding).is_err());
        service.apps.recovered();
        service.require_idle(binding).unwrap();

        let stale = service.apps.acquire(grant(owner), binding, HOST).unwrap();
        service.apps.recovered();
        let fresh = service
            .apps
            .acquire(
                Grant {
                    id: Uuid::new_v4(),
                    ..grant(owner)
                },
                binding,
                HOST,
            )
            .unwrap();
        drop(stale);
        assert_eq!(
            service.require_idle(binding).unwrap_err().to_string(),
            PENDING
        );
        drop(fresh);
        service.require_idle(binding).unwrap();
    }

    #[tokio::test]
    async fn cancelled_request_keeps_late_publish_until_withdrawal_confirmation() -> Result<()> {
        let service = Service::default();
        let owner = Uuid::new_v4();
        let binding = Uuid::new_v4();
        let mut ticket = service.apps.acquire(grant(owner), binding, HOST)?;
        let (entered, started) = oneshot::channel();
        let (complete, release) = oneshot::channel();
        let (reply, caller) = oneshot::channel::<Publication>();
        let (withdraw, withdrawing) = oneshot::channel();
        let (ack, withdrawn) = oneshot::channel();
        let worker = tokio::spawn(async move {
            let published = ticket
                .publish(move || {
                    entered.send(()).unwrap();
                    release.blocking_recv().unwrap();
                    Ok(serde_json::from_str("27").unwrap())
                })
                .await?;
            let id = reply.send(published).unwrap_err();
            withdraw.send(id).unwrap();
            withdrawn.await?;
            ticket.confirm(Ok(()))
        });
        started.await?;
        drop(caller);
        assert!(service.apps.acquire(grant(owner), binding, HOST).is_err());
        complete.send(()).unwrap();
        assert_eq!(withdrawing.await?.id().get(), 27);
        assert_eq!(
            service
                .drained(owner, grant(owner).run, None)
                .unwrap_err()
                .to_string(),
            PENDING
        );
        assert!(service.apps.acquire(grant(owner), binding, HOST).is_err());
        ack.send(()).unwrap();
        worker.await??;
        service.drained(owner, grant(owner).run, None)?;
        service.apps.acquire(grant(owner), binding, HOST)?;
        Ok(())
    }
}
