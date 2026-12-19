//! Disposable fixture only. The caller has already staged signed packages
//! with scripts/live/native-review-channel-image.sh. No user guest or PR inputs.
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
            Err(error) => {
                slot.cancel()?;
                return Err(error);
            }
        };
        // The blocking worker keeps the launch and slot borrowed by the
        // staged inputs. Stop remains available while sealing the image.
        // The worker cannot cross the durable start boundary until released.
        let pause = controller.pause_before_boot;
        let revoked = decision.revocation();
        let (ready, staged) = tokio::sync::oneshot::channel();
        let (allow, permission) = std::sync::mpsc::channel();
        let worker = tokio::task::spawn_blocking(move || {
            let result = controller.boot(&mut decision, &mut slot, || {
                ready.send(()).is_ok() && permission.recv().is_ok()
            });
            (decision, slot, result)
        });
        let cancelled = tokio::select! {
            biased;
            signal = &mut cancel => {
                revoked.revoke();
                Some(signal)
            }
            ready = staged => {
                if pause && ready.is_ok() {
                    // Exercise Stop deterministically while the three sealed
                    // inputs still belong to an unstarted reservation.
                    println!("sealed");
                    let signal = tokio::time::timeout(Duration::from_secs(10), &mut cancel).await;
                    revoked.revoke();
                    Some(signal.context("missing pre-boot Stop").and_then(|result| result))
                } else {
                    if ready.is_ok() { allow.send(())?; }
                    None
                }
            }
        };
        drop(allow);
        let (decision, mut slot, result) = worker.await?;
        if let Some(signal) = cancelled {
            slot.cancel()?;
            signal?;
            return Ok(None);
        }
        let boot = match result {
            Ok(Some(boot)) => boot,
            other => {
                slot.cancel()?;
                other?;
                return Ok(None);
            }
        };
        ensure!(boot.snapshot().run == launch, "source launch changed");
        let mut guest = Guest {
            child: launch_guest(&boot, &emulator, peer, fault)?,
            emulator: None,
        };
        drop(boot);
        let owner = Identity::read(guest.child.id())?.context("test guest failed to start")?;
        slot.launched(&owner)?;
        // Between spawn and identity discovery a crash must leave an
        // occupied slot. Keep an ordinary Stop queued through that boundary.
        let identity = tokio::time::timeout(Duration::from_secs(2), async {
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
        })
        .await??;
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
        if fault == Fault::Digest {
            // The test launcher reports a failed transfer before creating
            // any files. Require its precise diagnostic, never just EOF.
            use tokio::io::AsyncReadExt;
            let mut marker = [0; 8];
            tokio::time::timeout(Duration::from_secs(20), broker.read_exact(&mut marker)).await??;
            ensure!(&marker == b"BADHASH!", "unexpected guest admission");
            drop(broker);
            slot.drained()?;
            guest.stop()?;
            slot.finish()?;
            println!("PASS guest refused mismatched source digest before writing files");
            return Ok(None);
        }
        let attach = ReviewChannel::attach(launch, broker);
        let attached = tokio::select! {
            biased;
            signal = &mut cancel => signal.map(|_| None),
            channel = attach => channel.map(Some).map_err(Into::into),
        };
        let channel = match attached {
            Ok(Some(channel)) => Arc::new(channel),
            other => {
                // No route or stream was admitted during attach.
                slot.drained()?;
                guest.stop()?;
                slot.finish()?;
                other?;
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

fn launch_guest(
    boot: &Boot,
    emulator: &std::path::Path,
    peer: OwnedFd,
    fault: Fault,
) -> Result<Child> {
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
    let uptime = fs::read_to_string("/proc/uptime")?;
    let deadline = uptime
        .split_whitespace()
        .next()
        .context("missing boot clock")?
        .parse::<f64>()?
        + 60.0;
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
                "0".repeat(64)
            } else {
                boot.snapshot().sha256.clone()
            },
            if fault == Fault::Open {
                " unsolicited_open"
            } else {
                ""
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
            Ok(())
        });
    }
    Ok(command.spawn()?)
}
