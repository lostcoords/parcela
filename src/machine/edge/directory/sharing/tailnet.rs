//! The ordered agent session must remain free to pulse local routes and
//! process Stop while a private publication waits for a certificate.
//! Only a fresh pulse can promote the prepared alias to a pairing offer.
use super::*;
use crate::machine::{
    edge::{
        device::{
            Service,
            apps::{Grant, Prepared},
        },
        guests::AppGuests,
        store::Store,
    },
    ipc,
};
use tokio::sync::oneshot::{Receiver, error::TryRecvError};

const SETUP: Duration = Duration::from_secs(120);

pub(super) struct Pending {
    reply: Receiver<Result<Prepared>>,
    invite: Invitation,
    guests: Arc<AppGuests>,
    drains: Arc<super::super::drains::Drains>,
    grant: Grant,
    started: u64,
}

impl Pending {
    pub(super) fn progress(&mut self) -> std::result::Result<Option<Active>, &'static str> {
        let elapsed = Duration::from_millis(
            ipc::stamp()
                .ok()
                .and_then(|now| now.checked_sub(self.started))
                .ok_or("ended")?,
        );
        if !self.invite.local.live() || elapsed >= SETUP {
            return Err("private_route_timeout");
        }
        let route = match self.reply.try_recv() {
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Closed) => return Err("device_unavailable"),
            Ok(Err(e)) => {
                return Err(match e.to_string().as_str() {
                    "service_approval_required" => "service_approval_required",
                    "private_device_changed" | "device_unavailable" => "device_unavailable",
                    "tailnet_withdrawal_failed" => "tailnet_withdrawal_failed",
                    "private_certificate_unavailable" => "private_certificate_unavailable",
                    "private_dns_unavailable" => "private_dns_unavailable",
                    _ => "private_route_unavailable",
                });
            }
            Ok(Ok(prepared)) => prepared,
        };
        route.readiness()?;
        let app = App {
            stream: self.invite.backend.clone(),
            permission: Permission::Tailnet(route.domain()),
            local: self.invite.local.clone(),
            slot: route.slot(),
        };
        let pairing = route
            .claim()
            .bind(self.invite.publication, Arc::new(app), Access::Paired)
            .and_then(|lease| lease.pair_until_stopped(self.guests.clone()))
            .map_err(|_| "private_route_lost")?;
        self.drains.track(
            self.grant.owner,
            self.grant.run,
            Some(self.grant.id),
            pairing.receipt(),
        );
        Ok(Some(Active {
            pairing,
            endpoint: Endpoint::Tailnet(route),
        }))
    }
}

impl Directory {
    pub(in crate::machine::edge) fn invite_tailnet(
        &self,
        device: &Service,
        store: &Store,
        machine: &Machine,
        owner: Uuid,
        invite: Invitation,
    ) -> Result<Share> {
        let network = machine.tailnet.as_ref().context("tailnet_not_permitted")?;
        let host = invite.name.tailnet(owner, network)?;
        self.network.require_idle(|w| w.binding == host.binding)?;
        let entry = self.get(owner, invite.name.binding)?;
        ensure!(invite.local.live(), "binding_changed");
        let id = Uuid::new_v4();
        let started = ipc::stamp()?;
        let grant = Grant {
            owner,
            run: invite.run,
            id,
        };
        let reply = device.prepare(
            machine,
            grant,
            host.clone(),
            store.short_name(owner, invite.name.binding)?,
            &self.registry,
            &entry.claim,
        )?;
        Ok(Share {
            status: Shared {
                id,
                run: invite.run,
                generation: invite.publication.run,
                audience: Audience::Tailnet,
                service: invite.service.clone(),
                url: host.url(443),
                expires_at: None,
                short_url: None,
                state: "verifying".into(),
                certificate: None,
            },
            active: None,
            pending: Some(Pending {
                drains: self.drains.clone(),
                grant,
                reply,
                guests: Arc::new(AppGuests {
                    owner,
                    binding: invite.name.binding,
                    devices: device.devices(),
                    store: store.clone(),
                }),
                invite,
                started,
            }),
        })
    }
}
