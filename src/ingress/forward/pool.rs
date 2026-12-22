//! Exclusive upstreams scoped to one downstream TLS connection. A pool miss
//! never queues. HTTP/2 streams can open independent sockets concurrently.
use super::{Connection, Operation, Upload};
use crate::ingress::{Channel, LocalConnection, LocalRequest, lease::Route, lifetime::Deadline};
use hyper::{StatusCode, client::conn::http1};
use hyper_util::rt::TokioIo;
use std::{
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::{OwnedSemaphorePermit, oneshot};
use uuid::Uuid;

const IDLE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Default, Clone)]
pub(in crate::ingress) struct Pool(Arc<Mutex<Vec<Idle>>>);

struct Idle {
    id: Uuid,
    upstream: Upstream,
    route: Route,
    until: Deadline,
    _slots: [OwnedSemaphorePermit; 2],
}

pub(super) struct Upstream {
    pub sender: http1::SendRequest<Upload>,
    // Closing a partially consumed response cancels the driver immediately.
    cancel: oneshot::Sender<()>,
    recycle: Option<Recycle>,
}

struct Recycle {
    id: Uuid,
    // Tied to this socket and the same immutable publication as the HTTP driver.
    control: Option<Channel>,
    pool: Weak<Mutex<Vec<Idle>>>,
    slots: Arc<tokio::sync::Semaphore>,
}

impl Pool {
    // One timer per reusable driver, independent of request rate. A checked-out
    // socket cannot expire for at least another full idle interval. A socket
    // parked again in the meantime has a new deadline under the same lock.
    async fn expire(pool: &Weak<Mutex<Vec<Idle>>>, id: Uuid) {
        let mut wait = IDLE_TIMEOUT;
        loop {
            tokio::time::sleep(wait).await;
            wait = IDLE_TIMEOUT;
            let Some(pool) = pool.upgrade() else { continue };
            let mut idle = pool.lock().expect("idle sockets");
            if let Some(index) = idle.iter().position(|entry| entry.id == id) {
                wait = idle[index].until.remaining();
                if wait.is_zero() {
                    idle.remove(index);
                    return;
                }
            }
        }
    }

    fn take(&self, route: &Route) -> Option<Upstream> {
        let mut idle = self.0.lock().expect("idle sockets");
        while let Some(entry) = idle.pop() {
            if entry.route.same_publication(route)
                && entry.until.live()
                && entry.upstream.sender.is_ready()
                && !entry.upstream.cancel.is_closed()
            {
                return Some(entry.upstream);
            }
        }
        None
    }
}

impl Upstream {
    pub(super) async fn checkout(
        conn: &Connection,
        op: &Arc<Operation>,
        reusable: bool,
        started: Option<Duration>,
    ) -> Result<Self, StatusCode> {
        let route = &op.route;
        let local = |connection, control| {
            started.and_then(|started| {
                route.local(
                    LocalRequest {
                        started,
                        connection,
                    },
                    control,
                )
            })
        };
        if reusable && let Some(mut upstream) = conn.pool.take(route) {
            let recycle = upstream.recycle.as_mut().expect("pooled socket");
            let check = local(LocalConnection::Check(recycle.id), recycle.control.take())
                .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
            // A side channel proves the binding again before any HTTP bytes
            // are written. Never replay a submitted request, even on EOF.
            if let Ok(control) = check.await
                && upstream.sender.is_ready()
                && !upstream.cancel.is_closed()
            {
                recycle.control = Some(control);
                return Ok(upstream);
            }
            // The server may have closed an idle socket. A new connection
            // still has to pass the full proof under this same publication.
            if !op.active() {
                return Err(StatusCode::SERVICE_UNAVAILABLE);
            }
        }
        let id = reusable.then(Uuid::new_v4);
        let opening = local(id.map_or(LocalConnection::Once, LocalConnection::New), None);
        let recycle = id.filter(|_| opening.is_some()).map(|id| Recycle {
            id,
            control: None,
            pool: Arc::downgrade(&conn.pool.0),
            slots: conn.streams.idle.clone(),
        });
        let stream = opening
            .unwrap_or_else(|| route.open())
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let (sender, driver) = http1::Builder::new()
            .max_buf_size(64 * 1024)
            .handshake(TokioIo::new(stream))
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let (cancel, mut closed) = oneshot::channel();
        if let Some(socket) = &recycle {
            // Keep the publication drain live while idle, without holding a
            // request permit or pinning the original operation.
            let work = route.driver().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
            let route = route.clone();
            let pool = socket.pool.clone();
            let id = socket.id;
            tokio::spawn(async move {
                let _work = work;
                tokio::select! {
                    biased;
                    _ = &mut closed => return,
                    _ = route.guard(None) => {},
                    _ = Pool::expire(&pool, id) => return,
                    _ = driver => {}
                }
                // EOF or withdrawal frees both idle permits before the drain
                // completes. A concurrent release checks closure under this lock.
                drop(closed);
                if let Some(pool) = pool.upgrade() {
                    pool.lock()
                        .expect("idle sockets")
                        .retain(|entry| entry.id != id);
                }
            });
        } else {
            let op = op.clone();
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    _ = closed => {},
                    _ = op.revoked() => {},
                    _ = driver.with_upgrades() => {}
                }
            });
        }
        Ok(Self {
            sender,
            cancel,
            recycle,
        })
    }

    pub(super) fn release(self, route: &Route) {
        let Some(Recycle {
            id, pool, slots, ..
        }) = &self.recycle
        else {
            return;
        };
        if !self.sender.is_ready() || !route.active() {
            return;
        }
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            return;
        };
        // One hot service cannot fill the account's idle budget and
        // force every sibling checkout to open cold connections.
        let Some(service) = route.park() else { return };
        let Some(entries) = pool.upgrade() else {
            return;
        };
        let mut idle = entries.lock().expect("idle sockets");
        if idle.len() >= 4 || self.cancel.is_closed() {
            return;
        }
        let Ok(until) = Deadline::after(IDLE_TIMEOUT) else {
            return;
        };
        idle.push(Idle {
            id: *id,
            route: route.clone(),
            upstream: self,
            until,
            _slots: [slot, service],
        });
    }
}
