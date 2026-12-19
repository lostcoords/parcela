//! Installer probes and account diagnostics are separate. Only root may
//! request the machine-wide set of accounts with active runs.
use super::{
    Edge, Machine, ipc,
    protocol::{Health, Issuer, Usage},
};
use crate::machine::policy::{self, EDGE_SOCKET, ISSUER_SOCKET};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path, sync::Arc, time::Duration};
use tokio::{
    net::UnixStream,
    runtime::Builder,
    sync::Mutex,
    time::{Instant, timeout},
};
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
    // Keep the installer's readiness frame compatible across upgrades.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    issuer: Option<Issuer>,
}

pub(super) enum Service {
    Edge(Arc<Edge>),
    Issuer {
        installation: Uuid,
        edge_uid: u32,
        status: Issuer,
    },
}

fn digest(machine: &Machine) -> Result<String> {
    Ok(policy::digest(&serde_json::to_vec(machine)?))
}

pub(super) async fn serve(service: Service) -> Result<()> {
    // The issuer's setgid runtime directory assigns the edge group. Use
    // the same boundary as sign.sock, but no signing jobs or key access.
    let (role, mode) = match service {
        Service::Edge(_) => (EDGE_SOCKET, 0o600),
        Service::Issuer { .. } => (ISSUER_SOCKET, 0o660),
    };
    let listener = ipc::bind(&Path::new(role).with_extension("ready"), mode).await?;
    loop {
        let (mut peer, _) = listener.accept().await?;
        let Ok(caller) = ipc::peer(&peer) else {
            continue;
        };
        let admin = caller.uid == 0;
        if !admin && !matches!(&service, Service::Issuer {edge_uid, ..} if *edge_uid == caller.uid)
        {
            continue;
        }
        let _ = timeout(
            Duration::from_millis(350),
            answer(&mut peer, &service, admin),
        )
        .await;
    }
}

async fn answer(peer: &mut UnixStream, service: &Service, admin: bool) -> Result<()> {
    let request: Uuid = ipc::read(peer).await?;
    policy::require_installed_executable()?;
    let reply = match service {
        Service::Edge(edge) => {
            let store = edge.store.clone();
            let active = tokio::task::spawn_blocking(move || store.active_accounts()).await??;
            Probe {
                request,
                policy: digest(&edge.policy.borrow())?,
                idle: active.is_empty(),
                active: Some(active),
                issuer: None,
            }
        }
        Service::Issuer {
            installation,
            edge_uid,
            status,
        } => {
            // The issuer consults the administrator's file on every signing job.
            let policy = Machine::load()?;
            ensure!(
                policy.id == *installation
                    && policy.issuer_uid == ipc::uid()
                    && policy.edge_uid == *edge_uid,
                "issuer_changed"
            );
            Probe {
                request,
                policy: digest(&policy)?,
                idle: true,
                active: None,
                issuer: (!admin).then(|| status.clone()),
            }
        }
    };
    ipc::send(peer, &reply).await
}

/// Coalesce concurrent dashboard polls and bound load on the issuer's
/// readiness channel, including while that service is suspended.
#[derive(Default)]
pub(super) struct IssuerCheck(Mutex<Option<(u64, Instant, Option<Issuer>)>>);

impl IssuerCheck {
    async fn read(&self, machine: &Machine) -> Option<Issuer> {
        let mut cached = self.0.lock().await;
        if let Some((revision, at, status)) = cached.as_ref()
            && *revision == machine.revision
            && at.elapsed() < Duration::from_secs(1)
        {
            return status.clone();
        }
        let result = timeout(
            Duration::from_millis(450),
            check(machine, ISSUER_SOCKET, machine.issuer_uid),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|reply| reply.issuer);
        *cached = Some((machine.revision, Instant::now(), result.clone()));
        result
    }
}

pub(super) async fn diagnose(
    edge: &Edge,
    machine: &Machine,
    account: Uuid,
    challenge: Uuid,
) -> Health {
    let store = edge.store.clone();
    let revision = machine.revision;
    let (issuer, counts) = tokio::join!(
        edge.issuer_check.read(machine),
        tokio::task::spawn_blocking(move || store.usage(account, revision))
    );
    let (streams, control_streams) = edge.directory.streams_in_use(account);
    let (usage, dashboard) = match counts {
        Ok(Ok((runs, names, dashboard))) => (
            Some(Usage {
                runs,
                names,
                streams,
                control_streams,
            }),
            dashboard,
        ),
        _ => (None, None),
    };
    let certificate = dashboard.as_ref().and_then(|name| {
        edge.directory
            .get(account, name.binding)
            .ok()
            .map(|entry| entry.slot.status())
    });
    Health {
        challenge,
        protocol: ipc::VERSION,
        version: ipc::RELEASE.to_owned(),
        revision,
        issuer,
        usage,
        dashboard,
        certificate,
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        remote: machine
            .tailnet
            .as_ref()
            .filter(|policy| policy.dashboard.contains(&account))
            .map(|_| edge.device.health(account)),
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        withdrawals: edge.device.unresolved(account),
    }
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
        .block_on(confirm_async(machine))
}

pub(crate) async fn confirm_async(machine: &Machine) -> Result<()> {
    timeout(Duration::from_millis(650), async {
        tokio::try_join!(
            check(machine, EDGE_SOCKET, machine.edge_uid),
            check(machine, ISSUER_SOCKET, machine.issuer_uid)
        )
    })
    .await??;
    Ok(())
}

/// Only the authenticated edge may read its registry. In particular, the
/// administrator never opens an edge-writable SQLite database as root.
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
