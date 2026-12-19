//! Only signal a direct, unreaped child. Never signal a saved PID from
//! discovery or from the audit. A cleanup error keeps the slot occupied.
use super::Runtime;
use crate::{
    ingress::elapsed,
    process::{self, Identity},
    review::budget::Reservation,
};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, Metadata},
    io::Read,
    os::unix::fs::MetadataExt,
    process::Child,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(2);
const CHANGED: &str = "private review guest changed";

fn same(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

pub(super) struct Process {
    child: Child,
    owner: Option<Identity>,
    emulator: Option<Identity>,
    runtime: Runtime,
    socket: Metadata,
}

impl Process {
    pub(super) fn record(
        child: Child,
        runtime: &Runtime,
        socket: Metadata,
        slot: &mut Reservation,
    ) -> Result<Self> {
        // Install Drop before the first fallible action after spawn.
        let mut process = Self {
            child,
            owner: None,
            emulator: None,
            runtime: runtime.clone(),
            socket,
        };
        let owner = Identity::read(process.child.id())?.context("review sandbox exited")?;
        slot.launched(&owner)?;
        process.owner = Some(owner);
        Ok(process)
    }

    /// Finish recording a launch even if the caller requests cancellation
    /// while Bubblewrap is constructing the private PID namespace.
    pub(super) async fn register(&mut self, slot: &mut Reservation) -> Result<()> {
        let owner = self.owner.as_ref().context(CHANGED)?;
        let end = elapsed()? + LIMIT;
        loop {
            let tree = process::tree(std::slice::from_ref(owner))?;
            let mut matches = tree.into_iter().filter(|id| {
                fs::metadata(format!("/proc/{}/exe", id.pid))
                    .is_ok_and(|file| self.runtime.executable.matches(file))
            });
            if let Some(emulator) = matches.next() {
                ensure!(matches.next().is_none(), "ambiguous review emulator");
                self.emulator = Some(emulator);
                self.verify(false)?;
                return slot.running(self.emulator.as_ref().context(CHANGED)?);
            }
            ensure!(self.child.try_wait()?.is_none(), "review sandbox exited");
            ensure!(elapsed()? < end, "review emulator startup timeout");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub(super) fn verify(&self, attached: bool) -> Result<()> {
        self.runtime.check()?;
        let owner = self.owner.as_ref().context(CHANGED)?;
        let emulator = self.emulator.as_ref().context(CHANGED)?;
        let pid = emulator.pid;
        ensure!(
            self.runtime
                .executable
                .matches(fs::metadata(format!("/proc/{pid}/exe"))?)
                && same(
                    &fs::metadata(format!("/proc/{}/exe", owner.pid))?,
                    &fs::metadata("/usr/bin/bwrap")?
                )
                && same(&self.socket, &fs::metadata(format!("/proc/{pid}/fd/0"))?),
            CHANGED
        );
        for namespace in ["net", "pid", "mnt", "user"] {
            ensure!(
                !same(
                    &fs::metadata(format!("/proc/{pid}/ns/{namespace}"))?,
                    &fs::metadata(format!("/proc/self/ns/{namespace}"))?
                ),
                "missing review isolation"
            );
        }
        for protocol in ["tcp", "tcp6"] {
            let mut sockets = String::new();
            fs::File::open(format!("/proc/{pid}/net/{protocol}"))?
                .take(1024)
                .read_to_string(&mut sockets)?;
            ensure!(
                sockets.ends_with('\n') && sockets.lines().count() == 1,
                "unexpected review network socket"
            );
        }
        if attached {
            // QEMU installs its own seccomp policy during initialization.
            let status = fs::read_to_string(format!("/proc/{pid}/status"))?;
            self.runtime.check_identity(&status)?;
            ensure!(
                status.lines().any(|line| line == "NoNewPrivs:\t1")
                    && status.lines().any(|line| line == "Seccomp:\t2"),
                "missing review process restrictions"
            );
        }
        ensure!(
            process::tree(std::slice::from_ref(owner))?.contains(emulator),
            CHANGED
        );
        Ok(())
    }

    /// Losing the private channel can close QEMU's socket while the
    /// emulator is still alive. This is process liveness, never admission.
    pub(super) fn alive(&self) -> bool {
        self.owner.as_ref().is_some_and(Identity::alive)
            && self.emulator.as_ref().is_some_and(Identity::alive)
    }

    pub(super) async fn stop(&mut self) -> Result<()> {
        let deadline = elapsed()? + LIMIT;
        if self.child.try_wait()?.is_none() {
            self.child.kill()?;
        }
        while self.child.try_wait()?.is_none() || self.emulator_alive()? {
            ensure!(elapsed()? < deadline, "review guest cleanup pending");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    }

    fn emulator_alive(&self) -> Result<bool> {
        let Some(id) = &self.emulator else {
            return Ok(false);
        };
        Ok(Identity::read(id.pid)?.as_ref() == Some(id))
    }
}

pub(super) fn wait_for_probe(child: &mut Child, deadline: Duration) -> Result<()> {
    let mut wait = || -> Result<()> {
        loop {
            ensure!(elapsed()? < deadline, "review sandbox probe timed out");
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "review sandbox or KVM unavailable");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    if let Err(error) = wait() {
        kill_and_reap(child).context("review sandbox probe cleanup pending")?;
        return Err(error);
    }
    Ok(())
}

fn kill_and_reap(child: &mut Child) -> Result<()> {
    if child.try_wait()?.is_none() {
        // A concurrent exit can race the signal. Always attempt to reap.
        let _ = child.kill();
        let end = Instant::now() + LIMIT;
        while child.try_wait()?.is_none() {
            ensure!(Instant::now() < end, "review sandbox cleanup pending");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(())
}

impl Drop for Process {
    fn drop(&mut self) {
        // Unwinding cannot release capacity. Reap only our own child,
        // bounded even if a kernel operation prevents immediate exit.
        let _ = kill_and_reap(&mut self.child);
    }
}
