//! Disposable fixture only. The caller has already staged signed packages
//! with scripts/live/native-review-channel-image.sh. No user guest or PR inputs.
#[path = "mismatch.rs"]
mod mismatch;

use super::control::Control;
use anyhow::{Context, Result, ensure};
use parcela::{
    process::{self, Identity},
    review::{authority::Launch, budget::Reservation, channel::ReviewChannel, source::Boot},
};
use std::{
    env, fs, io,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{fs::MetadataExt, process::CommandExt},
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::net::UnixStream;

#[derive(Clone, Copy, PartialEq)]
pub enum Fault {
    None,
    Open,
    Digest,
    SlowPreface,
}

pub struct Fixture {
    pub channel: Arc<ReviewChannel>,
    pub decision: Launch,
    slot: Reservation,
    guest: Guest,
}

struct Guest {
    child: Child,
    emulator: Option<Identity>,
}

impl Guest {
    fn stop(&mut self) -> Result<()> {
        if self.child.try_wait()?.is_none() {
            self.child.kill()?;
        }
        self.child.wait()?;
        // The private PID namespace must have been destroyed. Never signal
        // a saved numeric PID or report successful teardown on ambiguity.
        if let Some(id) = &self.emulator {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Identity::read(id.pid)?.as_ref() == Some(id) {
                ensure!(Instant::now() < deadline, "QEMU still alive");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(())
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

// Runtime timers can pause during suspend. Bound every wait by the
// original CLOCK_BOOTTIME decision and check it again on completion.
async fn boot_ended(decision: &Launch) {
    while let Some(left) = decision.boot_remaining() {
        tokio::time::sleep(left.min(Duration::from_millis(25))).await;
    }
}

impl Fixture {
    pub async fn start_until(
        controller: Arc<Control>,
        mut decision: Launch,
        mut slot: Reservation,
        cancel: impl Future<Output = Result<()>>,
        started: impl FnOnce(),
        fault: Fault,
    ) -> Result<Option<Self>> {
        tokio::pin!(cancel);
        let launch = decision.run();
        // Resolve the test runner and private channel before committing to
        // a possible spawn. Up to that point a failure can cancel the slot.
        let setup = || {
            // SAFETY: geteuid has no arguments.
            ensure!(unsafe { libc::geteuid() } != 0, "refusing host root");
            let emulator =
                PathBuf::from(env::var_os("PARCELA_TEST_QEMU_USR").context("missing QEMU")?);
            let expected = fs::metadata(emulator.join("bin/qemu-system-x86_64"))?;
            let (broker, peer) = std::os::unix::net::UnixStream::pair()?;
            broker.set_nonblocking(true)?;
            let peer = OwnedFd::from(peer);
            anyhow::Ok((emulator, expected, UnixStream::from_std(broker)?, peer))
        };
        let (emulator, expected, mut broker, peer) = match setup() {
            Ok(resources) => resources,
            Err(error) => return Err(slot.failed_start(error)),
        };
        // The worker borrows the exact launch and slot while sealing,
        // checking approval and persisting the start record. Keep polling
        // Stop throughout. Never detach the worker with a reservation.
        let revoked = decision.revocation();
        let mut worker = tokio::task::spawn_blocking(move || {
            let result = controller.boot(&mut decision, &mut slot);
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
            ensure!(
                fault != Fault::Digest,
                "source mismatch check never started"
            );
            return Ok(None);
        };
        let mut command = guest_command(&boot, &emulator, peer, fault, &decision)
            .map_err(|cause| slot.failed_start(cause))?;
        // Drain any queued Stop after command preparation, immediately
        // before the synchronous fork. The child checks the deadline too.
        let spawn = tokio::select! {
            biased;
            signal = &mut cancel => Err(signal.err().unwrap_or_else(||
                anyhow::anyhow!("review stopped before spawn"))),
            _ = std::future::ready(()) => {
                if boot.snapshot().run != launch || decision.boot_remaining().is_none() {
                    Err(anyhow::anyhow!("review boot expired or revoked"))
                } else {
                    command.spawn().context("review sandbox spawn failed")
                }
            }
        };
        drop(command);
        drop(boot);
        let mut guest = Guest {
            child: spawn.map_err(|cause| slot.failed_start(cause))?,
            emulator: None,
        };
        let owner = Identity::read(guest.child.id())?.context("test guest failed to start")?;
        slot.launched(&owner)?;
        // Finish recording the exact emulator even when Stop or expiry
        // races discovery. Otherwise a live child could go unaccounted.
        let mut stopped = None;
        let identity = {
            let discovery = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let mut matching = process::tree(std::slice::from_ref(&owner))?
                        .into_iter()
                        .filter(|identity| {
                            fs::metadata(format!("/proc/{}/exe", identity.pid)).is_ok_and(|file| {
                                file.ino() == expected.ino() && file.dev() == expected.dev()
                            })
                        });
                    if let Some(identity) = matching.next() {
                        ensure!(matching.next().is_none(), "unexpected guest process");
                        return anyhow::Ok(identity);
                    }
                    ensure!(
                        guest.child.try_wait()?.is_none(),
                        "test guest failed to start"
                    );
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            });
            tokio::pin!(discovery);
            tokio::select! {
                biased;
                signal = &mut cancel => {
                    stopped = Some(signal);
                    discovery.await
                }
                _ = boot_ended(&decision) => {
                    stopped = Some(Ok(()));
                    discovery.await
                }
                result = &mut discovery => result,
            }??
        };
        let pid = identity.pid;
        guest.emulator = Some(identity);
        ensure!(
            fs::metadata(format!("/proc/{pid}/ns/net"))?.ino()
                != fs::metadata("/proc/self/ns/net")?.ino(),
            "QEMU lacks a private network namespace"
        );
        for protocol in ["tcp", "tcp6"] {
            let sockets = fs::read_to_string(format!("/proc/{pid}/net/{protocol}"))?;
            ensure!(
                sockets.lines().count() == 1,
                "unexpected QEMU network socket"
            );
        }
        slot.running(guest.emulator.as_ref().context("missing emulator")?)?;
        started();
        let mut refusal = false;
        let attach = async {
            if fault == Fault::Digest {
                // Never count EOF, an early exit or an expired lease as a
                // successful refusal of deliberately mismatched source.
                use tokio::io::AsyncReadExt;
                let mut marker = [0; 8];
                broker.read_exact(&mut marker).await?;
                ensure!(&marker == b"BADHASH!", "unexpected guest admission");
                refusal = true;
                return anyhow::Ok(None);
            }
            Ok(Some(ReviewChannel::attach(launch, broker).await?))
        };
        let attached = if let Some(signal) = stopped {
            drop(attach);
            signal.map(|_| None)
        } else {
            tokio::select! {
                biased;
                signal = &mut cancel => signal.map(|_| None),
                _ = boot_ended(&decision) => Ok(None),
                channel = attach => channel,
            }
        };
        let channel = match attached {
            Ok(Some(channel)) if decision.boot_remaining().is_some() => Arc::new(channel),
            other => {
                // No route was admitted. A completed handshake can race
                // the last clock check, so close it before recording drain.
                if let Ok(Some(channel)) = &other {
                    channel.close();
                    tokio::time::timeout(Duration::from_secs(3), channel.closed()).await?;
                }
                slot.drained()?;
                guest.stop()?;
                slot.finish()?;
                other?;
                if fault == Fault::Digest {
                    ensure!(refusal, "missing source digest rejection");
                    println!("PASS guest refused mismatched source digest before writing files");
                }
                return Ok(None);
            }
        };
        ensure!(
            guest.child.try_wait()?.is_none()
                && guest.emulator.as_ref().is_some_and(Identity::alive),
            "guest changed during attachment"
        );
        Ok(Some(Self {
            channel,
            decision,
            slot,
            guest,
        }))
    }

    pub async fn stop(&mut self) -> Result<()> {
        self.decision.stop();
        self.channel.close();
        tokio::time::timeout(Duration::from_secs(3), self.channel.closed()).await?;
        self.slot.drained()?;
        self.guest.stop()?;
        self.slot.finish()
    }

    pub fn alive(&self) -> bool {
        self.guest.emulator.as_ref().is_some_and(Identity::alive)
    }

    /// Simulate loss of the process, without notifying the channel.
    pub fn interrupt(&mut self) -> Result<()> {
        self.guest.stop()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.channel.close();
    }
}

fn guest_command(
    boot: &Boot,
    emulator: &std::path::Path,
    peer: OwnedFd,
    fault: Fault,
    decision: &Launch,
) -> Result<Command> {
    let fds = [
        boot.kernel().as_raw_fd(),
        boot.initrd().as_raw_fd(),
        boot.source().as_raw_fd(),
    ];
    let mut command = Command::new("/usr/bin/bwrap");
    command
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("HOME", "/tmp")
        .stdin(Stdio::from(peer))
        .stdout(Stdio::null())
        .args([
            "--die-with-parent",
            "--new-session",
            "--unshare-all",
            "--unshare-user",
            "--disable-userns",
            "--ro-bind",
            "/usr/bin/python3",
            "/usr/bin/python3",
            "--ro-bind",
            "/usr/bin/env",
            "/usr/bin/env",
            "--ro-bind",
            "/usr/lib",
            "/usr/lib",
            "--symlink",
            "usr/lib",
            "/lib64",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/bin",
            "/bin",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--dev-bind",
            "/dev/kvm",
            "/dev/kvm",
            "--size",
            "33554432",
            "--tmpfs",
            "/tmp",
            "--ro-bind-data",
            &fds[0].to_string(),
            "/kernel",
            "--ro-bind-data",
            &fds[1].to_string(),
            "/initrd",
            "--ro-bind-data",
            &fds[2].to_string(),
            "/source",
        ]);
    for resource in ["bin/qemu-system-x86_64", "lib", "share/qemu"] {
        command
            .arg("--ro-bind")
            .arg(emulator.join(resource))
            .arg(format!("/emulator/{resource}"));
    }
    // The existing watchdog runs in the private PID namespace. Its boot
    // clock deadline expires even if the driver is stopped or suspended.
    let deadline = decision.checked_at().as_secs_f64() + 60.0;
    let boot_by = decision.valid_until();
    command.args([
        "--remount-ro",
        "/",
        "--",
        "/usr/bin/python3",
        "-ISB",
        "-c",
        include_str!("../../src/proxy/dashboard/pulls/watch.py"),
        &deadline.to_string(),
        "/usr/bin/env",
        "LD_LIBRARY_PATH=/emulator/lib",
        "/emulator/bin/qemu-system-x86_64",
        "-L",
        "/emulator/share/qemu",
        "-nodefaults",
        "-no-user-config",
        "-no-reboot",
        "-display",
        "none",
        "-monitor",
        "none",
        "-serial",
        "none",
        "-nic",
        "none",
        "-machine",
        "accel=kvm",
        "-cpu",
        "host",
        "-m",
        "1024",
        "-smp",
        "1",
        "-sandbox",
        "on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny",
        "-device",
        "virtio-serial-pci",
        "-chardev",
        "socket,id=app,fd=0",
        "-device",
        "virtserialport,chardev=app,name=parcela.review",
        "-kernel",
        "/kernel",
        "-initrd",
        "/initrd",
        "-fw_cfg",
        "name=opt/parcela/source,file=/source",
        "-append",
        &format!(
            "quiet panic=1 parcela_review_fixture parcela_source_sha256={}{}",
            if fault == Fault::Digest {
                mismatch::flip_bit(&boot.snapshot().sha256)?
            } else {
                boot.snapshot().sha256.clone()
            },
            match fault {
                Fault::Open => " unsolicited_open",
                Fault::SlowPreface => " slow_preface",
                Fault::Digest => " wrong_digest",
                Fault::None => "",
            }
        ),
    ]);
    let parent = std::process::id();
    // SAFETY: only async-signal-safe Linux syscalls between fork and exec.
    // The three sealed descriptors stay close-on-exec in every other child.
    unsafe {
        command.pre_exec(move || {
            let core = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            let space = libc::rlimit {
                rlim_cur: 3 << 30,
                rlim_max: 3 << 30,
            };
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0
                || libc::setrlimit(libc::RLIMIT_CORE, &core) != 0
                || libc::setrlimit(libc::RLIMIT_AS, &space) != 0
                || libc::fcntl(fds[0], libc::F_SETFD, 0) != 0
                || libc::fcntl(fds[1], libc::F_SETFD, 0) != 0
                || libc::fcntl(fds[2], libc::F_SETFD, 0) != 0
            {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let mut now = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            if libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now) != 0 {
                return Err(io::Error::last_os_error());
            }
            if Duration::new(now.tv_sec as u64, now.tv_nsec as u32) >= boot_by {
                return Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
            }
            Ok(())
        });
    }
    Ok(command)
}
