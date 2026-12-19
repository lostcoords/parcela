//! Reservations survive a stop. Each publication has a unique cancellation
//! channel. A delayed stop or renewal can never act on its successor.
use anyhow::{Result, ensure};
use std::{net::SocketAddrV4, sync::Mutex, time::Duration};
use tokio::{sync::watch, time::Instant};
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(5);

/// Ordered within one reservation and listener lifetime. A service may
/// restart or reattach without advancing the whole workspace's run.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Publication {
    pub run: u64,
    pub revision: u64,
}

pub(super) struct Reservation {
    account: Uuid,
    listener: watch::Receiver<()>,
    slot: Mutex<Option<Route>>,
}

#[derive(Clone)]
pub(super) struct Route {
    pub address: SocketAddrV4,
    publication: Publication,
    deadline: watch::Receiver<Instant>,
    listener: watch::Receiver<()>,
}

/// The owner keeps this handle while it has current evidence for the backend.
/// Dropping the handle withdraws this publication, including upgraded streams.
#[must_use = "dropping the lease immediately withdraws the route"]
pub struct Lease {
    deadline: watch::Sender<Instant>,
    listener: watch::Receiver<()>,
}

impl Reservation {
    pub fn new(account: Uuid, listener: watch::Receiver<()>) -> Self {
        Self {
            account,
            listener,
            slot: Mutex::new(None),
        }
    }

    pub fn publish(
        &self,
        account: Uuid,
        publication: Publication,
        address: SocketAddrV4,
    ) -> Result<Lease> {
        ensure!(self.listener.has_changed().is_ok(), "listener stopped");
        ensure!(account == self.account, "wrong account for this name");
        ensure!(
            publication.run > 0 && publication.revision > 0,
            "invalid publication"
        );
        let mut slot = self.slot.lock().expect("route slot");
        if let Some(current) = slot.as_ref() {
            ensure!(!current.active(), "name already published");
            ensure!(publication > current.publication, "stale publication");
        }
        let (tx, deadline) = watch::channel(Instant::now() + TTL);
        *slot = Some(Route {
            address,
            publication,
            deadline,
            listener: self.listener.clone(),
        });
        Ok(Lease {
            deadline: tx,
            listener: self.listener.clone(),
        })
    }

    pub fn current(&self) -> Option<Route> {
        self.slot
            .lock()
            .expect("route slot")
            .as_ref()
            .filter(|r| r.active())
            .cloned()
    }
}

impl Lease {
    /// A late heartbeat cannot revive a dead publication.
    pub fn renew(&self) -> bool {
        self.listener.has_changed().is_ok()
            && self.deadline.send_if_modified(|until| {
                let now = Instant::now();
                if now >= *until {
                    return false;
                }
                *until = now + TTL;
                true
            })
    }
}

impl Route {
    pub(super) fn active(&self) -> bool {
        self.listener.has_changed().is_ok()
            && self.deadline.has_changed().is_ok()
            && *self.deadline.borrow() > Instant::now()
    }

    pub async fn revoked(mut self) {
        loop {
            let until = *self.deadline.borrow_and_update();
            if Instant::now() >= until {
                return;
            }
            tokio::select! {
                _ = self.listener.changed() => return,
                changed = self.deadline.changed() => if changed.is_err() {return},
                _ = tokio::time::sleep_until(until) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use tokio::time::advance;

    fn first(run: u64) -> Publication {
        Publication { run, revision: 1 }
    }

    #[tokio::test(start_paused = true)]
    async fn old_writer_cannot_replace_revoke_or_revive_a_lease() {
        let owner = Uuid::new_v4();
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 29015);
        let (_listener, lifetime) = watch::channel(());
        let slot = Reservation::new(owner, lifetime);
        assert!(slot.publish(Uuid::new_v4(), first(1), addr).is_err());
        let lease = slot.publish(owner, first(1), addr).unwrap();
        let original = slot.current().unwrap();
        assert!(slot.publish(owner, first(2), addr).is_err());
        advance(TTL - Duration::from_secs(1)).await;
        assert!(lease.renew());
        advance(Duration::from_secs(2)).await;
        assert!(original.active());
        advance(TTL).await;
        assert!(slot.current().is_none());
        assert!(slot.publish(owner, first(1), addr).is_err());
        let next = slot.publish(owner, first(2), addr).unwrap();
        assert!(!lease.renew());
        drop(lease);
        original.revoked().await;
        assert_eq!(slot.current().unwrap().publication, first(2));
        drop(next);
        assert!(slot.current().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn restart_replaces_one_endpoint_within_a_run() {
        let owner = Uuid::new_v4();
        let (_listener, lifetime) = watch::channel(());
        let api = Reservation::new(owner, lifetime.clone());
        let web = Reservation::new(owner, lifetime);
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 29018);
        let previous = api.publish(owner, first(3), addr).unwrap();
        advance(TTL - Duration::from_secs(1)).await;
        let other = web
            .publish(
                owner,
                first(3),
                SocketAddrV4::new(Ipv4Addr::LOCALHOST, 29019),
            )
            .unwrap();
        advance(Duration::from_secs(1)).await;
        let restart = Publication {
            run: 3,
            revision: 2,
        };
        let next = api.publish(owner, restart, addr).unwrap();
        assert!(!previous.renew());
        drop(previous);
        assert_eq!(api.current().unwrap().publication, restart);
        assert!(other.renew());
        assert_eq!(web.current().unwrap().publication, first(3));
        drop(next);
        for stale in [
            first(3),
            restart,
            Publication {
                run: 2,
                revision: u64::MAX,
            },
            Publication {
                run: 4,
                revision: 0,
            },
        ] {
            assert!(api.publish(owner, stale, addr).is_err());
        }
        let _later = api.publish(owner, first(4), addr).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn stopped_listener_revokes_upgrades_even_when_registry_and_writer_survive() {
        let owner = Uuid::new_v4();
        let (listener, lifetime) = watch::channel(());
        let slot = Reservation::new(owner, lifetime);
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 29017);
        let lease = slot.publish(owner, first(1), address).unwrap();
        let route = slot.current().unwrap();
        let before = Instant::now();
        drop(listener);
        route.revoked().await;
        assert_eq!(Instant::now(), before);
        assert!(!lease.renew());
        assert!(slot.current().is_none());
        assert!(slot.publish(owner, first(2), address).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn silent_supervisor_expires_open_stream() {
        let owner = Uuid::new_v4();
        let (_listener, lifetime) = watch::channel(());
        let slot = Reservation::new(owner, lifetime);
        let _lease = slot
            .publish(
                owner,
                first(1),
                SocketAddrV4::new(Ipv4Addr::LOCALHOST, 29016),
            )
            .unwrap();
        let before = Instant::now();
        slot.current().unwrap().revoked().await;
        assert_eq!(Instant::now() - before, TTL);
    }
}
