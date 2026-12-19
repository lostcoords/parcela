//! Installer readiness is a live round trip to both service identities.
//! Socket filenames, open TCP sockets and systemd state alone are insufficient.
use super::{Edge, Machine, ipc};
use crate::machine::policy::{self, EDGE_SOCKET, ISSUER_SOCKET, STATE};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs::File, path::Path, sync::Arc, time::Duration};
use tokio::{net::UnixStream, runtime::Builder, time::timeout};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    request: Uuid,
    policy: String,
    idle: bool,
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
        let idle = tokio::task::spawn_blocking(move || store.idle()).await??;
        Probe {
            request,
            policy: digest(&edge.policy.borrow())?,
            idle,
        }
    } else {
        // The issuer consults the administrator's file on every signing job.
        let policy = Machine::load()?;
        ensure!(policy.issuer_uid == ipc::uid(), "issuer_changed");
        Probe {
            request,
            policy: digest(&policy)?,
            idle: true,
        }
    };
    ipc::send(peer, &reply).await
}

async fn check(machine: &Machine, role: &str, uid: u32) -> Result<bool> {
    let mut peer = ipc::connect(&Path::new(role).with_extension("ready"), uid).await?;
    let request = Uuid::new_v4();
    ipc::send(&mut peer, &request).await?;
    let reply: Probe = ipc::read(&mut peer).await?;
    ensure!(
        reply.request == request && reply.policy == digest(machine)?,
        "policy_not_applied"
    );
    Ok(reply.idle)
}

fn round_trip(machine: &Machine, require_idle: bool) -> Result<()> {
    Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let (idle, _) = timeout(Duration::from_millis(650), async {
                tokio::try_join!(
                    check(machine, EDGE_SOCKET, machine.edge_uid),
                    check(machine, ISSUER_SOCKET, machine.issuer_uid)
                )
            })
            .await??;
            ensure!(
                !require_idle || idle,
                "stop all runs before changing the machine ports"
            );
            Ok(())
        })
}

pub fn confirm(machine: &Machine) -> Result<()> {
    round_trip(machine, false)
}

pub fn check_quiescent(machine: &Machine) -> Result<()> {
    round_trip(machine, true)
}

/// The lock excludes new port allocations until the entire administrative
/// operation has finished. A process exit automatically releases it.
pub fn quiescent(machine: &Machine) -> Result<File> {
    let guard = File::open(STATE)?;
    guard.try_lock()?;
    check_quiescent(machine)?;
    Ok(guard)
}
