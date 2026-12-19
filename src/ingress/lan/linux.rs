use super::{Advertisement, Network, discovery::Status, link::Link};
use crate::{
    ingress::{
        Access, Binding, Claim, Edge, Entry, Registry, Reservation, ServerLifetime, Source,
        issuer::Certificates, lease::Route, policy,
    },
    project::config::dns_label,
};
use anyhow::{Context, Result, ensure};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
};
use tokio::{
    net::TcpListener,
    task::{JoinHandle, JoinSet},
};

pub(in crate::ingress) struct Target {
    pub(in crate::ingress) original: Route,
    pub(super) status: Arc<Status>,
}

impl Target {
    pub(in crate::ingress) fn admit(
        &self,
        name: String,
        peer: Ipv4Addr,
        reservation: &Reservation,
    ) -> Option<(policy::Sni, IpAddr, String)> {
        if !self.status.ready() || !self.original.active() {
            return None;
        }
        reservation.current()?.grants?;
        Some((policy::Sni::lan(name)?, peer.into(), peer.to_string()))
    }
}

// Both the owner and accept loop hold a guard. Losing either closes
// admission, signals every lease and cancels already upgraded streams.
#[derive(Clone)]
struct Guard(Arc<Mutex<Option<ServerLifetime>>>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.lock().expect("LAN lifetime").take();
    }
}

pub struct Listener {
    guard: Guard,
    task: JoinHandle<()>,
    routes: Registry,
    certificates: Arc<Certificates>,
    address: Ipv4Addr,
    index: u32,
}

impl Listener {
    pub fn bind(
        network: &Network,
        port: u16,
        certificates: Arc<Certificates>,
        provider: Arc<rustls::crypto::CryptoProvider>,
    ) -> Result<Self> {
        let (link, socket) = Link::bind(network, port)?;
        let (edge, lifetime) = Edge::new(port, certificates.clone(), provider)?;
        let guard = Guard(Arc::new(Mutex::new(Some(lifetime))));
        let running = guard.clone();
        let index = link.index;
        let routes = edge.routes.clone();
        let task = tokio::spawn(async move {
            let _guard = running;
            tokio::select! {
                biased;
                _ = link.monitor() => {},
                _ = accept(&link.network, socket, edge) => {}
            }
        });
        Ok(Self {
            guard,
            task,
            routes,
            certificates,
            index,
            address: network.address,
        })
    }

    pub fn live(&self) -> bool {
        self.guard.0.lock().expect("LAN lifetime").is_some()
    }

    pub fn reserve(&self, name: &str, local: &Registry, claim: &Claim) -> Result<Claim> {
        let guard = self.guard.0.lock().expect("LAN lifetime");
        ensure!(guard.is_some(), "lan_interface_lost");
        alias(&self.routes, name, local, claim)
    }

    pub fn retire(&self, claim: &Claim) -> bool {
        self.routes.forget_durable(claim)
    }

    pub fn advertise(&self, name: &str) -> Result<Advertisement> {
        ensure!(self.live(), "lan_interface_lost");
        let entry = self.routes.entry(name).context("unknown LAN reservation")?;
        ensure!(
            self.certificates.current_for(name, entry.id),
            "lan_certificate_unavailable"
        );
        Advertisement::start(self.index, self.address, self.routes.clone(), name, &entry)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn alias(registry: &Registry, name: &str, local: &Registry, claim: &Claim) -> Result<Claim> {
    let label = name.strip_suffix(".local").context("expected .local")?;
    dns_label(label)?;
    ensure!(
        claim.name.strip_suffix(".localhost") == Some(label),
        "LAN alias differs from assigned local origin"
    );
    let entry = local
        .entry(&claim.name)
        .filter(|e| e.owned_by(claim))
        .context("unknown local claim")?;
    ensure!(
        matches!(entry.binding, Binding::Loopback(None | Some(Access::Local))),
        "expected a local app"
    );
    let original = entry
        .reservation
        .current()
        .filter(|r| !r.dashboard && r.grants.is_none())
        .context("local app unavailable")?;
    let mut names = registry.names.write().expect("LAN names");
    ensure!(
        !names.entries.contains_key(name),
        "duplicate LAN reservation"
    );
    // No independent quota or roster here. The local reservation already
    // accounts for this name, and admissions debit its actual shared limits.
    let target = Target {
        original,
        status: Arc::default(),
    };
    let private = Arc::new(Entry::new(
        Binding::Lan(target),
        entry.id,
        entry.account,
        entry.limits.clone(),
    ));
    let alias = Claim {
        name: name.into(),
        purpose: Some(Access::Paired),
        reservation: Arc::downgrade(&private.reservation),
        ..claim.clone()
    };
    names.entries.insert(name.into(), private);
    Ok(alias)
}

async fn accept(network: &Network, socket: TcpListener, edge: Edge) -> std::io::Result<()> {
    let mut tasks = JoinSet::new();
    loop {
        while tasks.try_join_next().is_some() {}
        let (tcp, peer) = socket.accept().await?;
        let SocketAddr::V4(address) = peer else {
            continue;
        };
        if !network.permits(*address.ip()) {
            continue;
        }
        let Ok(global) = edge.capacity.clone().try_acquire_owned() else {
            continue;
        };
        let edge = edge.clone();
        tasks.spawn(async move {
            let _ = tcp.set_nodelay(true);
            edge.serve(tcp, Source::Lan(*address.ip()), global).await
        });
    }
}

#[cfg(test)]
mod tests;
