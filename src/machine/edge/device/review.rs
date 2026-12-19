//! Optional control and preview sites on the existing device listener.
//! A review configuration failure never grants access to another origin.
use super::{
    Bridge, Certificates, Device, EDGE_STATE, Listener, Machine, Path, Result, Uuid, roots,
};
use crate::{
    ingress::issuer::{Operator, Scope},
    machine::{policy::Review, review},
    review::control::Endpoint,
};
use std::{sync::Arc, time::Duration};

pub(super) fn configure(
    machine: &Machine,
    mut listener: Listener,
    certs: Arc<Certificates>,
) -> (Listener, Option<Arc<Bridge>>) {
    let Some(site) = machine.review() else {
        return (listener, None);
    };
    match prepare(machine, site, &mut listener, certs) {
        Ok(bridge) => (listener, Some(Arc::new(bridge))),
        Err(_) => {
            eprintln!(
                "Private reviews unavailable. Check the review account, protected policies and operator sites."
            );
            (listener, None)
        }
    }
}

fn prepare(
    machine: &Machine,
    site: &Review,
    listener: &mut Listener,
    certs: Arc<Certificates>,
) -> Result<Bridge> {
    review::current(machine.id, site)?;
    let operator = |name: &str, scope: Scope| {
        let dir = Path::new(EDGE_STATE).join("certificates").join(name);
        Operator {
            scope,
            chain: dir.join("chain.pem"),
            key: dir.join("key.pem"),
            owner_uid: machine.edge_uid,
        }
    };
    let endpoint = Endpoint::new(site.assignment(machine))?;
    let peers = site.peers(machine.edge_uid)?;
    let reviews = listener.reviews(&site.control, &site.zone)?;
    let coverage = reviews.coverage(
        certs,
        operator(&site.control, Scope::Exact(site.control.clone())),
        operator(&site.zone, Scope::Children(site.zone.clone())),
        roots(),
    )?;
    Bridge::new(endpoint, reviews, coverage, peers)
}

pub(super) async fn run(installation: Uuid, device: Arc<Device>, bridge: &Bridge, site: &Review) {
    let edge_uid = crate::machine::ipc::uid();
    let policy = async {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let site = site.clone();
            let check = tokio::task::spawn_blocking(move || {
                review::current(installation, &site)?;
                site.peers(edge_uid)
            });
            if !matches!(check.await, Ok(Ok(_))) {
                return;
            }
        }
    };
    tokio::select! {
        _=bridge.run(device)=>{},
        _=policy=>{},
    }
    eprintln!(
        "Private review monitoring stopped. Verify enrollment and reconcile the installation."
    );
}
