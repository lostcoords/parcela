//! Disposable fixture only. The caller has already staged signed packages
//! with scripts/live/native-review-channel-image.sh. No user guest or PR inputs.
use anyhow::{Context, Result, ensure};
use parcela::{
    process::{self, Identity},
    review::{budget::Reservation, channel::ReviewChannel},
};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{
            fs::{MetadataExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::net::UnixStream;
use uuid::Uuid;

pub struct Fixture {
    pub channel: Arc<ReviewChannel>,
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
    pub async fn start(launch: Uuid) -> Result<Self> {
        Self::start_until(launch, std::future::pending(), || Ok(true), || {}, None)
            .await?
            .context("unexpected cancellation")
    }

    /// Exercise an untrusted bridge violation independently of peer death.
    pub async fn reject_guest_open() -> Result<()> {
        use parcela::ingress::Backend;
        use tokio::time::timeout;

        let mut bad = Self::boot(
            Uuid::new_v4(),
            true,
            std::future::pending(),
            || Ok(true),
            || {},
            None,
        )
        .await?
        .context("unexpected cancellation")?;
        let limit = Duration::from_secs(2);
        ensure!(
            matches!(timeout(limit, bad.channel.open()).await?, Err(e) if e.kind() == io::ErrorKind::ConnectionAborted)
        );
        timeout(limit, bad.channel.closed()).await?;
        ensure!(
            !bad.channel.available() && bad.guest.emulator.as_ref().is_some_and(Identity::alive)
        );
        bad.stop()
    }

    pub async fn start_until(
        launch: Uuid,
        cancel: impl Future<Output = Result<()>>,
        authorize: impl FnOnce() -> Result<bool>,
        started: impl FnOnce(),
        slot: Option<&mut Reservation>,
    ) -> Result<Option<Self>> {
        Self::boot(launch, false, cancel, authorize, started, slot).await
    }

    async fn boot(
        launch: Uuid,
        fault: bool,
        cancel: impl Future<Output = Result<()>>,
        authorize: impl FnOnce() -> Result<bool>,
        started: impl FnOnce(),
        mut slot: Option<&mut Reservation>,
    ) -> Result<Option<Self>> {
        tokio::pin!(cancel);
        ensure!(!launch.is_nil(), "empty test launch");
        // SAFETY: geteuid has no arguments.
        ensure!(unsafe { libc::geteuid() } != 0, "refusing host root");
        let expected = env::var("PARCELA_TEST_REVIEW_HASH").context("missing signed test image")?;
        let mut seal = tokio::task::spawn_blocking(move || {
            let (kernel_hash, initrd_hash) =
                expected.split_once(':').context("invalid test manifest")?;
            let kernel = sealed("kernel", 32 << 20, kernel_hash)?;
            let initrd = sealed("initrd", 384 << 20, initrd_hash)?;
            anyhow::Ok((kernel, initrd))
        });
        let (kernel, initrd) = tokio::select! {
            biased;
            signal = &mut cancel => {
                signal?;
                drop(seal.await??);
                if let Some(slot)=slot {slot.cancel()?;}
                return Ok(None);
            },
            images = &mut seal => images??,
        };
        let emulator = PathBuf::from(env::var_os("PARCELA_TEST_QEMU_USR").context("missing QEMU")?);
        let expected = fs::metadata(emulator.join("bin/qemu-system-x86_64"))?;
        let (broker, peer) = std::os::unix::net::UnixStream::pair()?;
        broker.set_nonblocking(true)?;
        let peer = OwnedFd::from(peer);
        // No source or guest resources leave the controller if the last
        // reviewer check fails after image verification.
        let decision = authorize();
        if !matches!(decision, Ok(true)) {
            drop((kernel, initrd, broker, peer));
            if let Some(slot) = slot {
                slot.cancel()?;
            }
            decision?;
            return Ok(None);
        }
        if let Some(slot) = slot.as_deref_mut() {
            slot.starting()?;
        }
        let mut guest = Guest {
            child: launch_guest(&kernel, &initrd, &emulator, peer, fault)?,
            emulator: None,
        };
        let owner = Identity::read(guest.child.id())?.context("test guest failed to start")?;
        if let Some(slot) = slot.as_deref_mut() {
            slot.launched(&owner)?;
        }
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
        if let Some(slot) = slot.as_deref_mut() {
            slot.running(guest.emulator.as_ref().context("missing emulator")?)?;
        }
        started();
        let attach = ReviewChannel::attach(launch, UnixStream::from_std(broker)?);
        let channel = tokio::select! {
            biased;
            signal=&mut cancel=>{
                signal?;
                // No route or stream was admitted during attach.
                if let Some(slot)=slot {
                    slot.drained()?;
                    guest.stop()?;
                    slot.finish()?;
                }else{guest.stop()?;}
                return Ok(None);
            },
            channel=attach=>Arc::new(channel?),
        };
        ensure!(
            guest.child.try_wait()?.is_none()
                && guest.emulator.as_ref().is_some_and(Identity::alive),
            "guest changed during attachment"
        );
        Ok(Some(Self { channel, guest }))
    }

    pub fn stop(&mut self) -> Result<()> {
        self.channel.close();
        self.guest.stop()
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

fn sealed(name: &str, cap: u64, digest: &str) -> Result<File> {
    let source = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(name)?;
    let info = source.metadata()?;
    ensure!(
        info.is_file() && (1..=cap).contains(&info.len()),
        "invalid test boot input"
    );
    // SAFETY: static C string. Check the returned descriptor before taking ownership.
    let fd = unsafe {
        libc::memfd_create(
            c"review-fixture".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    ensure!(fd >= 0, "sealed test image unavailable");
    // SAFETY: memfd_create returned a new, owned descriptor.
    let mut copy = unsafe { File::from_raw_fd(fd) };
    ensure!(
        io::copy(&mut source.take(cap + 1), &mut copy)? == info.len(),
        "boot input changed"
    );
    let seals = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    // SAFETY: valid fd owned by copy, integer seal flags.
    ensure!(
        unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, seals) } == 0,
        "unable to seal test image"
    );
    copy.rewind()?;
    let mut hash = Sha256::new();
    let mut block = [0; 64 * 1024];
    loop {
        let n = copy.read(&mut block)?;
        if n == 0 {
            break;
        }
        hash.update(&block[..n]);
    }
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    ensure!(actual == digest, "test image changed");
    copy.rewind()?;
    Ok(copy)
}

fn launch_guest(
    kernel: &File,
    initrd: &File,
    emulator: &std::path::Path,
    peer: OwnedFd,
    fault: bool,
) -> Result<Child> {
    let fds = [kernel.as_raw_fd(), initrd.as_raw_fd()];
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
        "-append",
        if fault {
            "quiet panic=1 parcela_review_fixture unsolicited_open"
        } else {
            "quiet panic=1 parcela_review_fixture"
        },
    ]);
    let parent = std::process::id();
    // SAFETY: only async-signal-safe Linux syscalls between fork and exec.
    // The two sealed descriptors stay close-on-exec in every other child.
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
