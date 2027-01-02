//! One optional private transport per installed edge. Startup, certificate
//! renewal and control-plane outages never block local HTTPS readiness.
pub(super) mod apps;
#[cfg(all(feature = "native-review", target_arch = "x86_64"))]
mod review;
#[cfg(all(feature = "native-review", target_arch = "x86_64"))]
use crate::review::control::device::{Bridge, Link};

use super::{
    control::Broker,
    dispatch::{Policy, Registry},
    maintenance::{Fence, Scope},
};
use crate::{
    ingress::{
        issuer::{Certificates, Slot},
        tailnet::{self, Listener},
    },
    machine::policy::{EDGE_STATE, Machine, Naming, Tailnet},
};
use anyhow::{Context, Result, ensure};
use parcela_tsnet::{Destination, Device, Incoming, Publication};
use rustls::{RootCertStore, crypto::CryptoProvider};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    net::UnixStream,
    sync::watch,
    task::{JoinSet, spawn_blocking},
    time::{MissedTickBehavior, interval, sleep},
};
use uuid::Uuid;

/// Devices paired with each owner's dashboard. Empty while the private
/// device is offline, when nothing can reach an app through it either.
pub(super) type Devices = Arc<std::sync::RwLock<std::collections::HashSet<(Uuid, String)>>>;

pub(super) struct Service {
    devices: Devices,
    online: watch::Sender<Weak<Online>>,
    apps: Arc<apps::Book>,
}

impl Default for Service {
    fn default() -> Self {
        Self {
            devices: Devices::default(),
            online: watch::channel(Weak::new()).0,
            apps: Arc::default(),
        }
    }
}

struct Online {
    device: Arc<Device>,
    listener: Arc<Listener>,
    certs: Arc<Certificates>,
    installation: Uuid,
    policy: Tailnet,
    dashboard: Option<Arc<Broker>>,
    #[cfg(all(feature = "native-review", target_arch = "x86_64"))]
    reviews: Option<Arc<Bridge>>,
}

struct Accepted {
    incoming: Incoming,
    #[cfg(all(feature = "native-review", target_arch = "x86_64"))]
    review: Option<Arc<Link>>,
}

fn dispatch(machine: &Machine, policy: &Tailnet) -> Result<Registry> {
    let dir = Path::new(EDGE_STATE).join("dispatch");
    let assignment = Policy::new(machine, policy)?;
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {
            // EDGE_STATE has a setgid bit for the issuer's read-only view
            // of local authorizations. No part of dispatch is shared.
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
            let registry = Registry::initialize(&dir, assignment)?;
            fs::File::open(EDGE_STATE)?.sync_all()?;
            Ok(registry)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Registry::open(&dir, assignment)
        }
        Err(error) => Err(error.into()),
    }
}

fn roots() -> RootCertStore {
    RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())
}

async fn refresh(device: Arc<Device>, slot: Slot, publication: Option<Publication>) -> Result<()> {
    spawn_blocking(move || {
        let material = device.certificate(publication)?;
        slot.load_embedded(
            material.chain.as_bytes(),
            material.key.as_bytes(),
            &roots(),
            &rustls::crypto::aws_lc_rs::default_provider(),
        )
    })
    .await?
}

impl Online {
    fn permitted(installation: Uuid) -> Result<()> {
        if let Some(fence) = Fence::read()? {
            ensure!(
                fence.installation == installation && fence.scope != Scope::Uninstall,
                "private transport suspended during removal"
            );
        }
        Ok(())
    }

    async fn removal(&self) -> Result<()> {
        // Local inhibition is independent of delayed SDK status or renewal.
        let mut tick = interval(Duration::from_millis(150));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let installation = self.installation;
            spawn_blocking(move || Self::permitted(installation)).await??;
        }
    }

    fn open(machine: &Machine, epoch: Uuid) -> Result<Arc<Self>> {
        Self::permitted(machine.id)?;
        let policy = machine
            .tailnet
            .as_ref()
            .context("private_dashboard_disabled")?;
        let certs = Arc::new(Certificates::operator());
        let crypto: Arc<CryptoProvider> = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let naming = match policy.names {
            Naming::Services => tailnet::Naming::Services,
            Naming::Domains => tailnet::Naming::Domains(
                policy
                    .zones
                    .iter()
                    .map(|(&id, zone)| (id, zone.suffix.clone()))
                    .collect(),
            ),
        };
        let listener = Listener::new(
            tailnet::Device {
                tailnet: policy.device.tailnet.clone(),
                fqdn: policy.device.fqdn.clone(),
                ips: policy.device.ips.clone(),
            },
            naming,
            certs.clone(),
            crypto,
        )?;
        #[cfg(all(feature = "native-review", target_arch = "x86_64"))]
        let (listener, reviews) = review::configure(machine, listener, certs.clone());
        let listener = Arc::new(listener);
        let registry = dispatch(machine, policy)?;
        let device = Arc::new(Device::open(&policy.config(), &policy.device)?);
        // The SDK can have waited for a control connection across the
        // entire uninstall. Never hand a stale handle to the broker.
        Self::permitted(machine.id)?;
        let dashboard = if policy.dashboard.is_empty() {
            None
        } else {
            let slot = certs.reserve(&policy.device.fqdn, Uuid::new_v4())?;
            Some(Broker::start(
                machine.id,
                epoch,
                &policy.device,
                registry,
                device.clone(),
                slot,
            )?)
        };
        Ok(Arc::new(Self {
            device,
            listener,
            certs,
            installation: machine.id,
            policy: policy.clone(),
            dashboard,
            #[cfg(all(feature = "native-review", target_arch = "x86_64"))]
            reviews,
        }))
    }

    fn admit(&self, accepted: Accepted, connections: &mut JoinSet<()>) -> Result<()> {
        let Incoming {
            tls,
            peer,
            source,
            destination,
            listener,
            control,
            control_only,
        } = accepted.incoming;
        let mut peer = self
            .listener
            .peer(&peer.node, peer.user, peer.incarnation)?;
        if control_only {
            peer.control_only();
        }
        let service = match listener {
            Destination::Node => None,
            Destination::Service { publication, fqdn } => Some((publication.id(), fqdn)),
        };
        let evidence = tailnet::Evidence {
            peer,
            source,
            destination,
            service,
        };
        #[cfg(all(feature = "native-review", target_arch = "x86_64"))]
        if let Some(link) = accepted.review {
            let dashboard = control.zip(self.dashboard.clone());
            connections.spawn(self.listener.accept_device_with_reviews(
                tls,
                evidence,
                move |io, h2| async move {
                    if let Some((authority, broker)) = dashboard {
                        broker.serve(io, h2, authority).await;
                    }
                },
                move |peer, request| {
                    let link = link.clone();
                    async move { link.handle(peer, request).await }
                },
            )?);
            return Ok(());
        }
        if let Some(verified) = control {
            let broker = self.dashboard.clone().context("dashboard_disabled")?;
            connections.spawn(
                self.listener
                    .accept_device(tls, evidence, move |io, h2| broker.serve(io, h2, verified))?,
            );
        } else {
            connections.spawn(self.listener.accept(tls, evidence)?);
        }
        Ok(())
    }

    async fn accept(&self) -> Result<()> {
        let mut connections = JoinSet::new();
        loop {
            while connections.try_join_next().is_some() {}
            let device = self.device.clone();
            #[cfg(all(feature = "native-review", target_arch = "x86_64"))]
            let monitor = self
                .reviews
                .as_ref()
                .map(|bridge| (bridge.clone(), self.listener.clone()));
            let accepted = spawn_blocking(move || {
                device.accept().map(|stream| {
                    stream.map(|incoming| Accepted {
                        #[cfg(all(feature = "native-review", target_arch = "x86_64"))]
                        review: monitor.and_then(|(bridge, listener)| {
                            bridge.accept(&device, &listener, &incoming)
                        }),
                        incoming,
                    })
                })
            })
            .await??;
            if let Some(stream) = accepted {
                // Malformed or over-quota streams are an individual refusal.
                let _ = self.admit(stream, &mut connections);
            }
        }
    }

    async fn review(&self) {
        #[cfg(all(feature = "native-review", target_arch = "x86_64"))]
        if let Some(bridge) = self.reviews.as_ref()
            && let Some(enrollment) = self.policy.review.as_ref()
        {
            review::run(self.installation, self.device.clone(), bridge, enrollment).await;
        }
        // Failure of the optional service cannot restart the device.
        std::future::pending().await
    }

    async fn maintain(&self, devices: &Devices) -> Result<()> {
        let Some(dashboard) = &self.dashboard else {
            return std::future::pending().await;
        };
        let mut ticks = 0_u8;
        let mut clock = interval(Duration::from_millis(150));
        clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            clock.tick().await;
            let device = self.device.clone();
            let broker = dashboard.clone();
            // Within two seconds a new pairing opens the owner's apps, and a
            // revoked one closes them.
            let list = ticks.is_multiple_of(10).then(|| devices.clone());
            ticks = (ticks + 1) % 10;
            let loss = spawn_blocking(move || {
                broker.expire()?;
                if let Some(list) = list {
                    let current = broker.devices()?;
                    *list.write().expect("paired devices") = current;
                }
                Ok::<_, anyhow::Error>(device.loss()?)
            })
            .await??;
            if let Some(loss) = loss {
                dashboard.loss(&loss.authority, loss.reason).await?;
                let device = self.device.clone();
                let broker = dashboard.clone();
                spawn_blocking(move || {
                    device.acknowledge(&loss)?;
                    broker.after_acknowledgement(&loss)
                })
                .await??;
            }
        }
    }

    async fn renew(&self) -> Result<()> {
        let Some(dashboard) = &self.dashboard else {
            return std::future::pending().await;
        };
        loop {
            let retry = dashboard.slot.renewal_due()
                && refresh(self.device.clone(), dashboard.slot.clone(), None)
                    .await
                    .is_err();
            sleep(Duration::from_secs(if retry { 60 } else { 300 })).await;
        }
    }

    async fn watch(&self, policy: &Tailnet) -> Result<()> {
        loop {
            sleep(Duration::from_secs(2)).await;
            let device = self.device.clone();
            let observed = spawn_blocking(move || device.status(None)).await??;
            ensure!(observed == policy.device, "private_device_changed");
        }
    }
}

impl Service {
    pub fn devices(&self) -> Devices {
        self.devices.clone()
    }

    pub fn health(&self, account: Uuid) -> super::protocol::Remote {
        let device = self.online.borrow().upgrade();
        let dashboard = device.as_ref().and_then(|d| d.dashboard.as_ref());
        super::protocol::Remote {
            online: device.is_some(),
            agent: dashboard.is_some_and(|d| d.attached(account)),
            certificate: dashboard.map(|d| d.slot.status()),
        }
    }

    pub async fn run(&self, policy: watch::Receiver<Arc<Machine>>, epoch: Uuid) -> Result<()> {
        loop {
            let machine = policy.borrow().clone();
            let Some(assignment) = machine.tailnet.as_ref() else {
                return std::future::pending().await;
            };
            let launch = machine.clone();
            match spawn_blocking(move || Online::open(&launch, epoch)).await {
                Ok(Ok(online)) => {
                    self.apps.recovered();
                    self.online.send_replace(Arc::downgrade(&online));
                    tokio::select! {
                        _=online.accept()=>{},
                        _=online.review()=>{},
                        _=online.entrances(machine.edge_uid)=>{},
                        _=online.renew()=>{},
                        _=online.maintain(&self.devices)=>{},
                        _=online.watch(assignment)=>{},
                        _=online.removal()=>{},
                    }
                    self.online.send_replace(Weak::new());
                    self.devices.write().expect("paired devices").clear();
                    let _ = spawn_blocking(move || drop(online)).await;
                }
                _ => {
                    self.online.send_replace(Weak::new());
                }
            }
            // Never invoke enrollment or change device, name policy or
            // backend on loss. The SDK holds an exclusive directory lease.
            sleep(Duration::from_secs(10)).await;
        }
    }

    pub async fn attach(&self, account: Uuid, stream: UnixStream) -> Result<()> {
        let mut device = self.online.subscribe();
        let state = device
            .borrow_and_update()
            .upgrade()
            .context("device_unavailable")?;
        let dashboard = state.dashboard.as_ref().context("dashboard_disabled")?;
        ensure!(dashboard.slot.current().is_some(), "certificate_pending");
        tokio::select! {
            biased;
            _=device.changed()=>Ok(()),
            result=dashboard.clone().attach(account,stream)=>result,
        }
    }
}
