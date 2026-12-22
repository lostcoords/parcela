//! One live local app binding. A reusable socket belongs to its original
//! relay until EOF. A side channel can check that socket, never acquire it.
use crate::{
    ingress::{LocalConnection, LocalRequest, elapsed},
    process::Accepted,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    io,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context as TaskContext, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, ReadBuf},
    net::{TcpStream, UnixStream},
};
use uuid::Uuid;

const WINDOW: usize = 128;

#[derive(Default)]
pub(in crate::machine::account) struct Local {
    sockets: Mutex<HashMap<Uuid, Arc<Socket>>>,
    scans: crate::process::ScanBatch<bool>,
    samples: Mutex<VecDeque<Sample>>,
}

struct Socket {
    accepted: Accepted,
    waiting: AtomicBool,
    pending: Mutex<Option<Pending>>,
}

pub(super) struct Pending {
    start: Duration,
    dispatched: Duration,
    ready: Duration,
    reused: bool,
}

#[derive(Clone, Copy)]
struct Sample {
    queue: u64,
    connect: u64,
    wait: u64,
    ttfb: u64,
    reused: bool,
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

impl Pending {
    pub fn dispatch(request: LocalRequest) -> Result<Self> {
        let dispatched = elapsed()?;
        Ok(Self {
            start: request.started,
            dispatched,
            ready: dispatched,
            reused: matches!(request.connection, LocalConnection::Check(_)),
        })
    }

    fn finish(self, now: Duration) -> Sample {
        Sample {
            queue: micros(self.dispatched.saturating_sub(self.start)),
            connect: micros(self.ready.saturating_sub(self.dispatched)),
            wait: micros(now.saturating_sub(self.ready)),
            ttfb: micros(now.saturating_sub(self.start)),
            reused: self.reused,
        }
    }
}

pub(super) struct Relay {
    local: Arc<Local>,
    id: Uuid,
    socket: Arc<Socket>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.local
            .sockets
            .lock()
            .expect("local sockets")
            .remove(&self.id);
    }
}

impl Local {
    pub(super) fn register(self: &Arc<Self>, id: Uuid, accepted: Accepted) -> Result<Relay> {
        let mut sockets = self.sockets.lock().expect("local sockets");
        ensure!(!sockets.contains_key(&id), "duplicate_relay");
        let socket = Arc::new(Socket {
            accepted,
            waiting: AtomicBool::new(false),
            pending: Mutex::default(),
        });
        sockets.insert(id, socket.clone());
        Ok(Relay {
            local: self.clone(),
            id,
            socket,
        })
    }

    pub(super) fn check(
        &self,
        id: Uuid,
        listener: &crate::process::VerifiedListener,
    ) -> Result<()> {
        let socket = self
            .sockets
            .lock()
            .expect("local sockets")
            .get(&id)
            .cloned()
            .context("relay_closed")?;
        #[cfg(test)]
        let mut timer = std::time::Instant::now();
        ensure!(
            self.scans.read(|| listener.revalidate().is_ok()),
            "listener_changed"
        );
        #[cfg(test)]
        super::latency::profile::lap(&mut timer, "listener");
        socket.accepted.verify_holder(listener)?;
        #[cfg(test)]
        super::latency::profile::lap(&mut timer, "accepted");
        Ok(())
    }

    pub(super) fn begin(&self, id: Uuid, mut pending: Pending) -> Result<()> {
        let sockets = self.sockets.lock().expect("local sockets");
        let socket = sockets.get(&id).context("relay_closed")?;
        pending.ready = elapsed()?;
        let mut next = socket.pending.lock().expect("pending local request");
        ensure!(next.is_none(), "relay_busy");
        *next = Some(pending);
        socket.waiting.store(true, Ordering::Release);
        Ok(())
    }

    pub fn snapshot(&self) -> Option<Value> {
        let samples = self.samples.lock().expect("local timings").clone();
        let now = elapsed().ok()?;
        let sockets = self.sockets.lock().expect("local sockets");
        let mut waiting = 0;
        let mut oldest = Duration::ZERO;
        for socket in sockets.values() {
            if let Some(pending) = socket
                .pending
                .lock()
                .expect("pending local request")
                .as_ref()
            {
                waiting += 1;
                oldest = oldest.max(now.saturating_sub(pending.start));
            }
        }
        drop(sockets);
        let Some(last) = samples.back() else {
            return (waiting > 0)
                .then(|| json!({"count":0, "waiting":waiting, "oldest_us":micros(oldest)}));
        };
        let slowest = samples.iter().max_by_key(|s| s.ttfb)?;
        let field = |get: fn(&Sample) -> u64| {
            let mut values: Vec<_> = samples.iter().map(get).collect();
            values.sort_unstable();
            json!({"last":get(last), "p95":values[(values.len()*95).div_ceil(100)-1], "slowest":get(slowest)})
        };
        Some(json!({
            "count": samples.len(),
            "waiting": waiting, "oldest_us": micros(oldest),
            "reused": samples.iter().filter(|s| s.reused).count(),
            "last_reused": last.reused,
            "queue_us": field(|s| s.queue),
            "connect_us": field(|s| s.connect),
            "wait_us": field(|s| s.wait),
            "ttfb_us": field(|s| s.ttfb),
        }))
    }
}

impl Relay {
    // The HTTP driver never half-closes a live request. Drop the other
    // direction too on cancellation, including while the app is silent.
    pub async fn copy(&self, edge: &mut UnixStream, app: &mut TcpStream) -> io::Result<()> {
        let (mut requests, mut downstream) = edge.split();
        let (read, mut upstream) = app.split();
        let mut responses = Responses { read, relay: self };
        tokio::select! {
            result = tokio::io::copy(&mut requests, &mut upstream) => result?,
            result = tokio::io::copy(&mut responses, &mut downstream) => result?,
        };
        Ok(())
    }
}

// Timestamp the first actual read, including an informational response.
// No HTTP parser, request identifiers or per-chunk locks in the relay.
struct Responses<'a> {
    read: tokio::net::tcp::ReadHalf<'a>,
    relay: &'a Relay,
}

impl AsyncRead for Responses<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let poll = Pin::new(&mut self.read).poll_read(cx, buf);
        let socket = &self.relay.socket;
        if buf.filled().len() > before && socket.waiting.load(Ordering::Acquire) {
            socket.waiting.store(false, Ordering::Relaxed);
            let pending = socket.pending.lock().expect("pending local request").take();
            if let (Some(pending), Ok(now)) = (pending, elapsed()) {
                let mut samples = self.relay.local.samples.lock().expect("local timings");
                if samples.len() == WINDOW {
                    samples.pop_front();
                }
                samples.push_back(pending.finish(now));
            }
        }
        poll
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slowest_column_is_a_single_request_and_percentiles_are_per_stage() {
        let local = Local::default();
        assert!(local.snapshot().is_none());
        for index in 1..=20 {
            let sample = Pending {
                start: Duration::ZERO,
                dispatched: Duration::from_micros(21 - index),
                ready: Duration::from_micros(30),
                reused: index > 1,
            }
            .finish(Duration::from_micros(100 * index));
            local.samples.lock().unwrap().push_back(sample);
        }
        let summary = local.snapshot().unwrap();
        assert_eq!(summary["reused"], 19);
        assert_eq!(
            summary["ttfb_us"],
            json!({"last":2000, "p95":1900, "slowest":2000})
        );
        assert_eq!(summary["queue_us"]["slowest"], 1);
        assert_eq!(summary["connect_us"]["slowest"], 29);
        assert_eq!(summary["wait_us"]["slowest"], 1970);
    }
}
