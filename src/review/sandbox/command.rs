//! No user-selectable command, device, host path, environment or listener.
use super::{Boot, Launch, Runtime};
use anyhow::{Result, ensure};
use std::{
    io::{self, Seek},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    process::{Command, Stdio},
    time::Duration,
};

fn sandbox_command(
    runtime: &Runtime,
    guest: Option<(&Boot, OwnedFd)>,
    deadline: Duration,
) -> Result<Command> {
    let mut fds = vec![
        runtime.executable.file.as_raw_fd(),
        runtime.libraries.file.as_raw_fd(),
        runtime.firmware.file.as_raw_fd(),
    ];
    let mut command = Command::new("/usr/bin/bwrap");
    command
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("HOME", "/tmp")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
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
            // The controller checks process identity from outside. The
            // emulator needs no view of procfs, including the host's.
            "--dev",
            "/dev",
            "--dev-bind",
            "/dev/kvm",
            "/dev/kvm",
            "--size",
            "33554432",
            "--tmpfs",
            "/tmp",
            "--ro-bind-fd",
            &fds[0].to_string(),
            "/emulator/bin/qemu-system-x86_64",
            "--ro-bind-fd",
            &fds[1].to_string(),
            "/emulator/lib",
            "--ro-bind-fd",
            &fds[2].to_string(),
            "/emulator/share/qemu",
        ]);
    if let Some((boot, peer)) = guest {
        command.stdin(Stdio::from(peer));
        for (mut file, path) in [
            (boot.kernel(), "/kernel"),
            (boot.initrd(), "/initrd"),
            (boot.source(), "/source"),
        ] {
            // The broker may have inspected a Boot before handoff.
            ensure!(file.stream_position()? == 0, "review boot input advanced");
            let fd = file.as_raw_fd();
            fds.push(fd);
            command.args(["--ro-bind-data", &fd.to_string(), path]);
        }
    }
    ensure!(fds.iter().all(|fd| *fd > 2), "unsafe review descriptor");
    command.args(["--remount-ro", "/", "--", "/usr/bin/python3", "-ISB", "-c"]);
    restrict(&mut command, fds, deadline);
    Ok(command)
}

pub(super) fn probe_command(runtime: &Runtime, deadline: Duration) -> Result<Command> {
    let mut command = sandbox_command(runtime, None, deadline)?;
    // Linux x86-64 kvm.h: KVM_GET_API_VERSION = _IO(0xAE, 0), KVM_API_VERSION = 12.
    command.arg(concat!(
        "import fcntl, os, sys\n",
        "if not os.access('/emulator/bin/qemu-system-x86_64', os.X_OK): sys.exit(1)\n",
        "with open('/emulator/share/qemu/bios-256k.bin', 'rb') as firmware:\n",
        "    if not firmware.read(1): sys.exit(1)\n",
        "with open('/dev/kvm', 'r+b', buffering=0) as kvm:\n",
        "    sys.exit(fcntl.ioctl(kvm, 0xAE00) != 12)\n",
    ));
    Ok(command)
}

pub(super) fn guest_command(
    boot: &Boot,
    runtime: &Runtime,
    peer: OwnedFd,
    decision: &Launch,
) -> Result<Command> {
    // The existing watchdog runs in the private PID namespace. Its boot
    // clock deadline expires even if the driver is stopped or suspended.
    let deadline = decision.checked_at() + runtime.lifetime;
    let boot_by = decision
        .valid_until()
        .min(decision.confirm_by())
        .min(deadline);
    let mut command = sandbox_command(runtime, Some((boot, peer)), boot_by)?;
    command.args([
        concat!(
            "import time, sys\n",
            "if time.clock_gettime_ns(time.CLOCK_BOOTTIME) >= int(sys.argv.pop(1)): sys.exit(124)\n",
            include_str!("../../proxy/dashboard/pulls/watch.py")
        ),
        &boot_by.as_nanos().to_string(),
        &deadline.as_secs_f64().to_string(),
        "/usr/bin/env",
        "LD_LIBRARY_PATH=/emulator/lib",
        "/emulator/bin/qemu-system-x86_64",
        "-L",
        "/emulator/share/qemu",
        "-bios",
        "/emulator/share/qemu/bios-256k.bin",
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
            "quiet panic=1 parcela_review parcela_recipe={} parcela_source_sha256={}",
            boot.snapshot().recipe,
            boot.snapshot().sha256,
        ),
    ]);
    Ok(command)
}

pub(super) fn restrict(command: &mut Command, fds: Vec<i32>, boot_by: Duration) {
    let parent = std::process::id();
    // SAFETY: only async-signal-safe Linux syscalls between fork and exec.
    // Mark even inherited, non-CLOEXEC host credentials close-on-exec.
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
                || libc::syscall(
                    libc::SYS_close_range,
                    3u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            for &fd in &fds {
                if libc::fcntl(fd, libc::F_SETFD, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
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
}
