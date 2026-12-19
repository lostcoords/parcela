//! Installer readiness is a live round trip to both service identities.
//! Socket filenames, open TCP sockets and systemd state alone are insufficient.
use super::{Edge, Machine, ipc};
use crate::machine::policy::{self, EDGE_SOCKET, ISSUER_SOCKET};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path, sync::Arc, time::Duration};
use tokio::{net::UnixStream, runtime::Builder, time::timeout};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    request: Uuid,
    policy: String,
    idle: bool,
    // Earlier candidate services only reported machine-wide idleness.
    #[serde(default)]
    active: Option<BTreeSet<Uuid>>,
}

fn digest(machine: &Machine) -> Result<String> {
    Ok(policy::digest(&serde_json::to_vec(machine)?))
}

pub(super) async fn serve(role: &str, edge: Option<Arc<Edge>>) -> Result<()> {
    let listener = ipc::bind(&Path::new(role).with_extension("ready"), 0o600)?;
    loop {
        let (mut peer, _) = listener.accept().await?;
        if ipc::check(&peer, 0).is_err() {
            continue;
        }
        let _ = timeout(
            Duration::from_millis(350),
            answer(&mut peer, edge.as_deref()),
        )
        .await;
    }
}

async fn answer(peer: &mut UnixStream, edge: Option<&Edge>) -> Result<()> {
    let request: Uuid = ipc::read(peer).await?;
    policy::require_installed_executable()?;
    let reply = if let Some(edge) = edge {
        let store = edge.store.clone();
        let active = tokio::task::spawn_blocking(move || store.active_accounts()).await??;
        Probe {
            request,
            policy: digest(&edge.policy.borrow())?,
            idle: active.is_empty(),
            active: Some(active),
        }
    } else {
        // The issuer consults the administrator's file on every signing job.
        let policy = Machine::load()?;
        ensure!(policy.issuer_uid == ipc::uid(), "issuer_changed");
        Probe {
            request,
            policy: digest(&policy)?,
            idle: true,
            active: None,
        }
    };
    ipc::send(peer, &reply).await
}

async fn check(machine: &Machine, role: &str, uid: u32) -> Result<Probe> {
    let mut peer = ipc::connect(&Path::new(role).with_extension("ready"), uid).await?;
    let request = Uuid::new_v4();
    ipc::send(&mut peer, &request).await?;
    let reply: Probe = ipc::read(&mut peer).await?;
    ensure!(
        reply.request == request && reply.policy == digest(machine)?,
        "policy_not_applied"
    );
    Ok(reply)
}

pub fn confirm(machine: &Machine) -> Result<()> {
    Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            timeout(Duration::from_millis(650), async {
                tokio::try_join!(
                    check(machine, EDGE_SOCKET, machine.edge_uid),
                    check(machine, ISSUER_SOCKET, machine.issuer_uid)
                )
            })
            .await??;
            Ok(())
        })
}

/// Only the authenticated edge may read its registry. In particular, the
/// administrator never opens an edge-writable SQLite database as root.
#[cfg(target_os = "linux")]
pub(crate) fn active_accounts(machine: &Machine) -> Result<BTreeSet<Uuid>> {
    let probe = Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            timeout(
                Duration::from_millis(650),
                check(machine, EDGE_SOCKET, machine.edge_uid),
            )
            .await?
        })?;
    match probe.active {
        Some(active) => {
            ensure!(
                active.is_empty() == probe.idle,
                "invalid edge activity reply"
            );
            Ok(active)
        }
        None if probe.idle => Ok(BTreeSet::new()),
        None => anyhow::bail!("stop all runs with parcela down before upgrading the older edge"),
    }
}
