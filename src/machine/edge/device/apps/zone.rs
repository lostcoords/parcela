//! `parcela.<zone>` leads to the dashboard of the zone's owner. It only
//! redirects, and only while DNS and the zone's certificate are verified.
use super::{Certificates, Domain, Listener, Online, Slot, roots};
use crate::ingress::Claim;
use anyhow::{Result, ensure};
use std::{sync::Arc, time::Duration};
use tokio::{task::JoinSet, time::sleep};
use uuid::Uuid;

struct Entrance {
    listener: Arc<Listener>,
    certs: Arc<Certificates>,
    slot: Slot,
    claim: Option<Claim>,
}

impl Drop for Entrance {
    fn drop(&mut self) {
        if let Some(claim) = &self.claim {
            self.listener.release(claim);
        }
        self.certs.remove(&self.slot);
    }
}

impl Online {
    /// Ends only with the device. Each zone recovers on its own.
    pub(in crate::machine::edge::device) async fn entrances(&self, edge_uid: u32) {
        let mut zones = JoinSet::new();
        for (&owner, zone) in &self.policy.zones {
            if !self.policy.dashboard.contains(&owner) {
                continue;
            }
            let name = zone.dashboard_name();
            let source = zone.operator(edge_uid);
            let ips = self.policy.device.ips.clone();
            let listener = self.listener.clone();
            let certs = self.certs.clone();
            zones.spawn(async move {
                loop {
                    let domain = Arc::new(Domain::new(owner, &name, &ips));
                    let _ = serve(&listener, &certs, owner, &name, &source, &domain).await;
                    sleep(Duration::from_secs(30)).await;
                }
            });
        }
        while zones.join_next().await.is_some() {}
        std::future::pending().await
    }
}

async fn serve(
    listener: &Arc<Listener>,
    certs: &Arc<Certificates>,
    owner: Uuid,
    name: &str,
    source: &crate::ingress::issuer::Operator,
    domain: &Arc<Domain>,
) -> Result<()> {
    let mut entrance = Entrance {
        listener: listener.clone(),
        certs: certs.clone(),
        slot: certs.reserve(name, Uuid::new_v4())?,
        claim: None,
    };
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    loop {
        domain.refresh().await?;
        // A failed reload keeps the current certificate while it is valid.
        let _ = entrance
            .slot
            .load_operator(source, &roots(), &provider)
            .await;
        ensure!(
            entrance.slot.current().is_some(),
            "private_certificate_unavailable"
        );
        if entrance.claim.is_none() {
            let (live, slot) = (domain.clone(), entrance.slot.clone());
            entrance.claim = Some(listener.dashboard_redirect(name, owner, move || {
                live.current() && slot.current().is_some()
            })?);
        }
        sleep(domain.refresh_in()).await;
    }
}
