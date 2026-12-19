//! A lease closes admission synchronously. Its drain includes upstream drivers,
//! pending handshakes and upgraded streams, even with a stalled downstream.
use std::{io, time::Duration};
use tokio::{sync::watch, time::Instant};

/// A suspend-aware clock is necessary even on hosts where Instant pauses
/// during sleep. A failed clock read must never extend a lease.
pub(crate) fn elapsed() -> io::Result<Duration> {
    #[cfg(target_os = "linux")]
    let clock = libc::CLOCK_BOOTTIME;
    #[cfg(target_os = "macos")]
    let clock = libc::CLOCK_MONOTONIC;
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is writable for exactly one timespec.
    if unsafe { libc::clock_gettime(clock, &mut ts) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32))
}

#[derive(Clone, Copy)]
pub(super) struct Deadline {
    instant: Instant,
    boot: Duration,
}

impl Deadline {
    pub(super) fn after(ttl: Duration) -> io::Result<Self> {
        Ok(Self {
            instant: Instant::now() + ttl,
            boot: elapsed()?.saturating_add(ttl),
        })
    }

    pub(super) fn capped(self, other: Self) -> Self {
        Self {
            instant: self.instant.min(other.instant),
            boot: self.boot.min(other.boot),
        }
    }

    pub(super) fn cap_at(mut self, boot_deadline: Duration) -> Self {
        self.boot = self.boot.min(boot_deadline);
        self
    }

    pub(super) fn remaining(self) -> Duration {
        let Ok(now) = elapsed() else {
            return Duration::ZERO;
        };
        self.boot
            .saturating_sub(now)
            .min(self.instant.saturating_duration_since(Instant::now()))
    }

    pub(super) fn live(self) -> bool {
        Instant::now() < self.instant && elapsed().is_ok_and(|now| now < self.boot)
    }
}

pub(super) struct Owner {
    until: watch::Sender<Deadline>,
    count: watch::Receiver<usize>,
}

#[derive(Clone)]
pub(super) struct Lifetime {
    until: watch::Receiver<Deadline>,
    count: watch::Sender<usize>,
}

pub(super) struct Work(watch::Sender<usize>);

/// Read-only receipt for a publication. The listener can close admission
/// synchronously and keep serving unrelated routes while old work releases
/// its permits. A receipt cannot prolong or renew the publication.
pub(crate) struct Drain {
    until: watch::Receiver<Deadline>,
    count: watch::Receiver<usize>,
}

impl Drain {
    pub(crate) fn closed(&self) -> bool {
        self.until.has_changed().is_err()
    }

    pub(crate) fn empty(&self) -> bool {
        *self.count.borrow() == 0
    }
}

impl Owner {
    pub(crate) fn receipt(&self) -> Drain {
        Drain {
            until: self.until.subscribe(),
            count: self.count.clone(),
        }
    }

    pub fn start(ttl: Duration) -> io::Result<(Self, Lifetime)> {
        Self::until(Deadline::after(ttl)?)
    }

    pub(super) fn until(end: Deadline) -> io::Result<(Self, Lifetime)> {
        if !end.live() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "deadline elapsed"));
        }
        let (until, deadline) = watch::channel(end);
        let (work, count) = watch::channel(0);
        Ok((
            Self { until, count },
            Lifetime {
                until: deadline,
                count: work,
            },
        ))
    }

    pub fn renew(&self, ttl: Duration) -> bool {
        Deadline::after(ttl).is_ok_and(|deadline| self.renew_until(deadline))
    }

    pub(super) fn renew_until(&self, next: Deadline) -> bool {
        self.until.send_if_modified(|deadline| {
            if !deadline.live() || !next.live() {
                return false;
            }
            *deadline = next;
            true
        })
    }

    pub async fn drain(self) -> io::Result<()> {
        let Self { until, mut count } = self;
        drop(until);
        let wait = async {
            // All senders dropping also means that no work remains.
            let _ = count.wait_for(|&active| active == 0).await;
        };
        tokio::time::timeout(Duration::from_secs(2), wait)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "drain_pending: admission closed"))
    }
}

impl Lifetime {
    pub fn live(&self) -> bool {
        self.until.has_changed().is_ok() && self.until.borrow().live()
    }

    pub fn enter(&self) -> Option<Work> {
        // Order this increment against the drain's first count read. A clone
        // acquired just before closure cannot slip through after the ack.
        self.count
            .send_if_modified(|active| {
                if !self.live() {
                    return false;
                }
                *active += 1;
                true
            })
            .then(|| Work(self.count.clone()))
    }

    pub async fn revoked(mut self) {
        loop {
            let deadline = *self.until.borrow_and_update();
            if !deadline.live() {
                return;
            }
            let check = deadline
                .instant
                .min(Instant::now() + Duration::from_secs(1));
            tokio::select! {
                changed = self.until.changed() => if changed.is_err() { return },
                _ = tokio::time::sleep_until(check) => {}
            }
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n -= 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_receipt_tracks_work_after_the_owner_is_gone_without_keeping_it_live() {
        let (owner, life) = Owner::start(Duration::from_secs(5)).unwrap();
        let receipt = owner.receipt();
        assert!(!receipt.closed() && receipt.empty());
        let first = life.enter().unwrap();
        let second = life.enter().unwrap();
        drop(owner);
        assert!(receipt.closed() && !receipt.empty());
        assert!(life.enter().is_none());
        drop(first);
        assert!(!receipt.empty());
        drop(second);
        assert!(receipt.empty());
    }

    #[tokio::test(start_paused = true)]
    async fn drain_closes_before_waiting_and_reports_stalled_work() {
        let (owner, active) = Owner::start(Duration::from_secs(60)).unwrap();
        let first = active.enter().unwrap();
        let drain = tokio::spawn(owner.drain());
        active.clone().revoked().await;
        assert!(active.enter().is_none());
        assert!(!drain.is_finished());
        assert_eq!(
            drain.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        drop(first);
        assert!(active.enter().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_waiter_is_released_only_after_the_last_operation() {
        let (owner, active) = Owner::start(Duration::from_secs(60)).unwrap();
        let first = active.enter().unwrap();
        let last = active.enter().unwrap();
        let drain = tokio::spawn(owner.drain());
        active.clone().revoked().await;
        drop(first);
        tokio::task::yield_now().await;
        assert!(!drain.is_finished());
        drop(last);
        drain.await.unwrap().unwrap();
    }
}
