//! One disposable Linux x86-64 KVM guest per approved review. A failed
//! start never falls back to host execution. The controller owns edge
//! withdrawal and must explicitly complete teardown before reusing a slot.
mod command;
mod process;
mod runtime;
#[cfg(test)]
mod tests;

use super::{
    authority::{Authority, GitHub, Inputs, Launch, Probe, Revocation, Verified},
    budget::Reservation,
    channel::ReviewChannel,
    source::Boot,
};
use crate::{
    ingress::{Backend, elapsed},
    project::config::dns_label,
};
use anyhow::{Context, Result, ensure};
use process::Process;
pub use runtime::Runtime;
use std::{
    fs,
    os::fd::{AsRawFd, OwnedFd},
    sync::Arc,
    time::Duration,
};
use tokio::{net::UnixStream, sync::watch};
use uuid::Uuid;

/// A dropped startup future must revoke the decision even if its blocking
/// worker is still finishing a read. The outstanding audit stays occupied.
struct Pending(Option<Revocation>);

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            stop.revoke();
        }
    }
}

/// Never restart the consent clock, including after host suspend.
async fn boot_ended(decision: &Launch, deadline: Duration) {
    while let Some(left) = decision.boot_remaining() {
        let Ok(now) = elapsed() else { break };
        if now >= deadline {
            break;
        }
        tokio::time::sleep(left.min(deadline - now).min(Duration::from_millis(25))).await;
    }
}

impl Runtime {
    /// Check the installed service's isolation and KVM access before readiness.
    /// This blocking check mounts the pinned runtime but never starts an emulator.
    pub fn probe(&self) -> Result<()> {
        self.check()?;
        let deadline = elapsed()? + Duration::from_secs(5);
        let mut child = command::probe_command(self, deadline)?
            .spawn()
            .context("review sandbox probe spawn failed")?;
        process::wait_for_probe(&mut child, deadline)
    }

    /// Call with the confirmed launch and its installation reservation.
    /// `prepare` runs on a blocking worker. It must return only the result of
    /// `Manifest::prepare`, `before_boot` and `start` for these exact handles,
    /// or None for a cancellation before start. It must honor revocation.
    /// `cancel` ends on Stop, logout, peer loss or controller shutdown.
    /// `started` reports durable process registration, never browser access.
    pub async fn start_until(
        &self,
        mut decision: Launch,
        mut slot: Reservation,
        prepare: impl FnOnce(&mut Launch, &mut Reservation) -> Result<Option<Boot>> + Send + 'static,
        cancel: impl Future<Output = Result<()>>,
        started: impl FnOnce(),
    ) -> Result<Option<Guest>> {
        tokio::pin!(cancel);
        let run = decision.run();
        let peer_id = decision.peer();
        let session = decision.session();
        let binding = slot.binding();
        let revoked = decision.revocation();
        let mut guard = Pending(Some(revoked.clone()));
        let setup = || {
            self.check()?;
            ensure!(slot.reserved()?.run == run, "wrong review reservation");
            let (broker, peer) = std::os::unix::net::UnixStream::pair()?;
            broker.set_nonblocking(true)?;
            let socket = fs::metadata(format!("/proc/self/fd/{}", peer.as_raw_fd()))?;
            anyhow::Ok((UnixStream::from_std(broker)?, OwnedFd::from(peer), socket))
        };
        let (broker, peer, socket) = setup().map_err(|cause| slot.failed_start(cause))?;

        let mut worker = tokio::task::spawn_blocking(move || {
            let result = prepare(&mut decision, &mut slot);
            (decision, slot, result)
        });
        let (cancelled, joined) = tokio::select! {
            biased;
            signal = &mut cancel => {
                revoked.revoke();
                (Some(signal), worker.await)
            }
            result = &mut worker => (None, result),
        };
        let (decision, mut slot, result) =
            joined.context("review worker interrupted, slot requires recovery")?;
        // Check before handling even an error. A replaced slot must never
        // be cancelled or completed on behalf of the original worker.
        ensure!(
            slot.binding() == binding
                && decision.run() == run
                && decision.session() == session
                && decision.peer() == peer_id,
            "review worker changed the launch or reservation, recovery required"
        );
        let boot = result.map_err(|error| slot.failed_start(error))?;
        if let Some(signal) = cancelled {
            if boot.is_some() {
                drop(boot);
                return Err(slot.failed_start(
                    signal
                        .err()
                        .unwrap_or_else(|| anyhow::anyhow!("review stopped before spawn")),
                ));
            }
            signal.map_err(|error| slot.failed_start(error))?;
        }
        let Some(boot) = boot else {
            slot.cancel()?;
            return Ok(None);
        };

        let deadline = decision.checked_at() + self.lifetime;
        let prepare_command = || {
            let snapshot = boot.snapshot();
            ensure!(
                snapshot.run == run
                    && snapshot.image == decision.details().inputs.image
                    && snapshot.repository == decision.details().repository
                    && snapshot.head == decision.details().head
                    && snapshot.base == decision.details().base
                    && snapshot.scope == decision.details().inputs.scope
                    && dns_label(&snapshot.recipe).is_ok(),
                "review boot changed"
            );
            slot.started(run)?;
            self.check()?;
            command::guest_command(&boot, self, peer, &decision)
        };
        let mut command = prepare_command().map_err(|cause| slot.failed_start(cause))?;
        // Poll a queued Stop again after all synchronous setup and before
        // the fork. The child checks the absolute deadline before exec.
        let spawn = tokio::select! {
            biased;
            signal = &mut cancel => Err(signal.err().unwrap_or_else(||
                anyhow::anyhow!("review stopped before spawn"))),
            _ = std::future::ready(()) => {
                if revoked.ended() || !decision.can_spawn() ||
                    !elapsed().is_ok_and(|now| now < deadline) {
                    Err(anyhow::anyhow!("review boot expired or revoked"))
                } else {
                    command.spawn().context("review sandbox spawn failed")
                }
            }
        };
        drop(command);
        drop(boot);
        let child = spawn.map_err(|cause| slot.failed_start(cause))?;
        let mut process = Process::record(child, self, socket, &mut slot)?;
        let mut stopped = None;
        {
            let registration = process.register(&mut slot);
            tokio::pin!(registration);
            tokio::select! {
                biased;
                signal = &mut cancel => {
                    stopped = Some(signal);
                    registration.await
                }
                _ = boot_ended(&decision, deadline) => {
                    stopped = Some(Ok(()));
                    registration.await
                }
                result = &mut registration => result,
            }?;
        }
        started();
        let attached = if let Some(signal) = stopped {
            drop(broker);
            signal.map(|_| None)
        } else {
            tokio::select! {
                biased;
                signal = &mut cancel => signal.map(|_| None),
                _ = boot_ended(&decision, deadline) => Ok(None),
                channel = ReviewChannel::attach(run, broker) => channel.map(Some).map_err(Into::into),
            }
        };
        let channel = match attached {
            Ok(Some(channel)) => Arc::new(channel),
            other => {
                destroy(&mut slot, &mut process, None).await?;
                other?;
                return Ok(None);
            }
        };
        // A handshake can race a withdrawal or a suspend. Recheck after
        // process inspection, before transferring ownership to the caller.
        let verified = process.verify(true);
        let admit = tokio::select! {
            biased;
            signal = &mut cancel => signal.map(|_| false),
            _ = std::future::ready(()) => verified.map(|_| decision.boot_remaining().is_some()
                && elapsed().is_ok_and(|now| now < deadline)),
        };
        if !matches!(admit, Ok(true)) {
            destroy(&mut slot, &mut process, Some(&channel)).await?;
            admit?;
            return Ok(None);
        }
        let (renew, approvals) = watch::channel(deadline.min(decision.valid_until()));
        let monitor = channel.clone();
        let login = decision.session_revocation();
        tokio::spawn(async move {
            tokio::select! {
                _ = monitor.closed() => return,
                _ = login.revoked() => (),
                _ = revoked.revoked() => (),
                _ = approval_ended(approvals) => (),
            }
            monitor.close();
        });
        guard.0 = None;
        Ok(Some(Guest {
            channel,
            renew,
            decision,
            slot,
            process,
            deadline,
        }))
    }
}

/// Retained backend handles also lose the private channel at expiration.
/// Runtime timers alone cannot observe time spent suspended.
async fn approval_ended(mut approvals: watch::Receiver<Duration>) {
    loop {
        let Ok(now) = elapsed() else { return };
        let until = *approvals.borrow_and_update();
        if now >= until {
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep((until - now).min(Duration::from_millis(25))) => (),
            renewed = approvals.changed() => if renewed.is_err() { return },
        }
    }
}

#[must_use = "withdraw edge admission and call stop to release the installation slot"]
pub struct Guest {
    channel: Arc<ReviewChannel>,
    renew: watch::Sender<Duration>,
    decision: Launch,
    slot: Reservation,
    process: Process,
    deadline: Duration,
}

impl Guest {
    pub fn decision(&self) -> &Launch {
        &self.decision
    }

    /// Required after attachment and before each edge renewal. Never hand
    /// the launch to a callback that could replace it with another approval.
    pub fn recheck<G: GitHub>(
        &mut self,
        authority: &Authority<G>,
        peer: Uuid,
        inputs: &Inputs,
    ) -> Result<()> {
        let result = self
            .probe(peer)
            .and_then(|probe| authority.check(probe, inputs))
            .and_then(|proof| self.apply(proof));
        if result.is_err() {
            self.revoke();
        }
        result
    }
    pub(super) fn probe(&mut self, peer: Uuid) -> Result<Probe> {
        self.decision.probe(peer)
    }

    pub(super) fn apply(&mut self, proof: Verified) -> Result<()> {
        let result = self.decision.apply(proof).and_then(|_| {
            self.authorized()?;
            self.renew
                .send(self.valid_until())
                .context("review channel withdrawn")
        });
        if result.is_err() {
            self.revoke();
        }
        result
    }

    /// The operator can impose a shorter lifetime than the approval.
    pub fn valid_until(&self) -> Duration {
        self.deadline.min(self.decision.valid_until())
    }

    pub fn live(&self) -> bool {
        self.decision.live()
            && elapsed().is_ok_and(|now| now < *self.renew.borrow())
            && self.channel.available()
    }

    fn authorized(&self) -> Result<()> {
        ensure!(self.live(), "review unavailable");
        self.process
            .verify(true)
            .inspect_err(|_| self.channel.close())?;
        ensure!(self.live(), "review expired during verification");
        Ok(())
    }

    /// The edge must also cap its lease at the current approval deadline
    /// and monitor login and peer revocation until withdrawal completes.
    pub fn channel(&self) -> Result<Arc<ReviewChannel>> {
        self.authorized()?;
        Ok(self.channel.clone())
    }

    pub fn alive(&self) -> bool {
        self.process.alive()
    }

    pub fn revoke(&mut self) {
        self.decision.stop();
        self.channel.close();
    }

    /// Withdraw and drain the edge first. Consume the guest so even a
    /// cancelled stop or failed audit invokes the process guard. Uncertain
    /// cleanup retains the slot for explicit reconciliation.
    pub async fn stop(mut self) -> Result<()> {
        self.revoke();
        destroy(&mut self.slot, &mut self.process, Some(&self.channel)).await
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        self.revoke();
    }
}

async fn destroy(
    slot: &mut Reservation,
    process: &mut Process,
    channel: Option<&ReviewChannel>,
) -> Result<()> {
    if let Some(channel) = channel {
        channel.close();
        tokio::time::timeout(Duration::from_secs(3), channel.closed()).await?;
    }
    slot.drained()?;
    process.stop().await?;
    slot.finish()
}
