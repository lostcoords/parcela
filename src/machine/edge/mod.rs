//! Two dedicated service roles. The edge holds no developer credentials
//! and never receives a dial target. The issuer never listens on TCP.
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub mod control;
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
mod device;
mod directory;
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub mod dispatch;
mod health;
pub(crate) use health::active_accounts;
pub use health::confirm;
#[cfg(target_os = "macos")]
pub(crate) use health::confirm_async;
pub(crate) mod maintenance;
pub mod protocol;
mod session;
pub(crate) mod shortcut;
pub mod store;

use super::{
    install, ipc,
    policy::{ANCHOR, Account, EDGE_SOCKET, ISSUER_SOCKET, Machine, SIGNER},
    startup::Startup,
};
use crate::{
    ingress::{
        Listener,
        issuer::{Anchor, Certificates, Client, Signer},
    },
    state::private::Lock,
};
use anyhow::{Context, Result, ensure};
use directory::Directory;
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicU64},
    time::Duration,
};
use store::Store;
use tokio::{
    net::{TcpListener, UnixListener},
    sync::{Semaphore, watch},
    task::{JoinSet, spawn_blocking},
    time::{MissedTickBehavior, interval},
};
use uuid::Uuid;

pub async fn issuer() -> Result<()> {
    let machine = Machine::load().context(Startup::POLICY)?;
    ipc::role(&machine, machine.issuer_uid)?;
    let path = Path::new(ISSUER_SOCKET);
    let _lock = Lock::acquire(&path.with_extension("lock")).context(Startup::LOCK)?;
    let signer = Signer::open(Path::new(SIGNER)).context(Startup::SIGNER)?;
    let health = health::Service::Issuer {
        installation: machine.id,
        edge_uid: machine.edge_uid,
        status: protocol::Issuer {
            version: ipc::RELEASE.to_owned(),
            valid_from: signer.valid_from(),
            expires_at: signer.expires_at(),
        },
    };
    let socket = ipc::bind(path, 0o660).await.context(Startup::CONTROL)?;
    let signing = signer.serve(socket, machine.edge_uid, move |name, binding| {
        let now = Machine::load()?;
        ensure!(
            now.id == machine.id
                && now.issuer_uid == machine.issuer_uid
                && now.edge_uid == machine.edge_uid,
            "installation_changed"
        );
        store::authorized(&now, name, binding)
    });
    tokio::select! {
        result=signing=>result,
        result=health::serve(health)=>result,
    }
}

struct Edge {
    epoch: Uuid,
    policy: watch::Sender<Arc<Machine>>,
    store: Store,
    directory: Arc<Directory>,
    revision: AtomicU64,
    connected: Mutex<HashMap<Uuid, session::Online>>,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    device: device::Service,
    issuer_check: health::IssuerCheck,
}

impl Edge {
    async fn monitor(self: Arc<Self>) -> Result<()> {
        let mut clock = interval(Duration::from_millis(400));
        clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            clock.tick().await;
            let next = spawn_blocking(Machine::load).await??;
            let old = self.policy.borrow().clone();
            if next == *old {
                continue;
            }
            ensure!(
                next.id == old.id
                    && next.revision > old.revision
                    && next.edge_uid == old.edge_uid
                    && next.issuer_uid == old.issuer_uid
                    && next.local == old.local
                    && next.lan == old.lan,
                "incompatible_machine_policy"
            );
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            ensure!(next.tailnet == old.tailnet, "private_policy_changed");
            let changed = next.clone();
            let store = self.store.clone();
            spawn_blocking(move || store.sync_policy(&changed)).await??;
            // A reservation holds a policy read guard through installation.
            // Resize and publish together so a first name cannot be created
            // under the previous limit after resize observed an empty set.
            self.policy.send_modify(|current| {
                for a in current.accounts.iter().filter(|a| a.enabled) {
                    if let Ok(new) = next.account(a.uid)
                        && new.id == a.id
                    {
                        if !new.allow_lan {
                            self.directory.disallow_lan(a.id);
                        }
                        self.directory.resize(a.id, new.streams);
                    } else {
                        self.directory.disallow_lan(a.id);
                        self.directory.disable(a.id);
                    }
                }
                *current = Arc::new(next);
            });
            self.directory.refresh();
        }
    }

    async fn serve(self: Arc<Self>, socket: UnixListener) -> Result<()> {
        let mut handshakes = HashMap::<u32, Arc<Semaphore>>::new();
        // Leave blocking workers available for policy, health and store
        // operations even when the account directory stops responding.
        let lookups = Arc::new(Semaphore::new(12));
        let mut tasks = JoinSet::new();
        loop {
            while tasks.try_join_next().is_some() {}
            let (peer, _) = socket.accept().await?;
            let Ok(cred) = ipc::peer(&peer) else { continue };
            let Ok(account) = self.policy.borrow().account(cred.uid).cloned() else {
                continue;
            };
            let permits = handshakes
                .entry(account.uid)
                .or_insert_with(|| Arc::new(Semaphore::new(3)));
            let Ok(permit) = permits.clone().try_acquire_owned() else {
                continue;
            };
            let server = self.clone();
            let identity = session::Verification::new(permit, lookups.clone());
            tasks.spawn(async move {
                let _ = session::serve(peer, server, account, identity).await;
            });
        }
    }
}

pub async fn run() -> Result<()> {
    #[cfg(target_os = "macos")]
    let machine = install::edge_policy().context(Startup::POLICY)?;
    #[cfg(not(target_os = "macos"))]
    let machine = Machine::load().context(Startup::POLICY)?;
    ipc::role(&machine, machine.edge_uid)?;
    let path = Path::new(EDGE_SOCKET);
    let _lock = Lock::acquire(&path.with_extension("lock")).context(Startup::LOCK)?;
    let mut sockets = install::listeners(&machine)
        .context(Startup::SOCKETS)?
        .into_iter()
        .map(|s| {
            s.set_nonblocking(true)?;
            TcpListener::from_std(s)
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    #[cfg(target_os = "macos")]
    install::wait_for_policy(&machine)
        .await
        .context(Startup::CLAIM)?;
    let store = Store::open(&machine).context(Startup::STORE)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = Arc::new(Certificates::default());
    // Installation verifies the primary pair first, followed by the
    // optional portless pair. Never put application names on the latter.
    let extra = if machine.local.extra_dashboard() {
        Some(Listener::local(
            sockets.split_off(2),
            tls.clone(),
            provider.clone(),
        )?)
    } else {
        None
    };
    let (listener, registry) = Listener::local(sockets, tls.clone(), provider.clone())?;
    let policy = watch::channel(Arc::new(machine.clone())).0;
    let alias = tls.reserve(crate::ingress::shortcut::HOST, machine.id)?;
    let attach = |routes: &crate::ingress::Registry| {
        let slot = alias.clone();
        shortcut::attach(routes, &registry, policy.subscribe(), move || {
            slot.current().is_some()
        })
    };
    attach(&registry)?;
    if let Some((_, routes)) = &extra {
        attach(routes)?;
    }
    let portless = async move {
        match extra {
            Some((listener, _)) => listener.run().await,
            None => std::future::pending().await,
        }
    };
    let issuer = Client::new(
        ISSUER_SOCKET.into(),
        machine.issuer_uid,
        Anchor::read(Path::new(ANCHOR), 0)?,
    );
    let directory = Arc::new(Directory::new(registry, tls, provider, issuer));
    let accounts: HashMap<Uuid, &Account> = machine
        .accounts
        .iter()
        .filter(|a| a.enabled)
        .map(|a| (a.id, a))
        .collect();
    for (owner, name) in store.names()? {
        directory.load(
            accounts.get(&owner).context("unknown_reservation_owner")?,
            &name,
            false,
        )?;
    }
    let edge = Arc::new(Edge {
        epoch: Uuid::new_v4(),
        revision: AtomicU64::new(1),
        policy,
        store,
        directory: directory.clone(),
        connected: Mutex::default(),
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        device: device::Service::default(),
        issuer_check: health::IssuerCheck::default(),
    });
    let socket = ipc::bind(path, 0o666).await.context(Startup::CONTROL)?;
    let transport = async {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        return edge.device.run(edge.policy.subscribe(), edge.epoch).await;
        #[cfg(not(all(target_os = "linux", feature = "native-tailnet")))]
        std::future::pending::<Result<()>>().await
    };
    tokio::select! {
        result=transport=>result,
        result=listener.run()=>result.context("https_stopped"),
        result=portless=>result.context("dashboard_listener_stopped"),
        result=directory.maintain(alias)=>result,
        result=edge.clone().monitor()=>result,
        result=health::serve(health::Service::Edge(edge.clone()))=>result,
        result=edge.clone().serve(socket)=>result,
    }
}
