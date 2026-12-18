//! Offline, single-use screenshots. No VM files, app ports, browser protocols
//! or guest-supplied image decoders are exposed to the host dashboard.
use super::{Github, Result};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::Path,
};

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) const FRAME: usize = 960 * 600 * 4;
const IMAGE: &str = "Check the private review image directory, kernel and initrd.";
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const RUN: &str =
    "The isolated preview failed. Check KVM, Bubblewrap, QEMU and offline app requirements.";
#[derive(PartialEq, Eq)]
pub(super) struct Image {
    pub kernel: String,
    pub initrd: String,
}

fn copy_digest(path: &Path, limit: u64, mut out: impl Write) -> Result<String> {
    let mut input = crate::state::private::credential(path)
        .map_err(|_| IMAGE)?
        .take(limit + 1);
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let n = input.read(&mut buffer).map_err(|_| IMAGE)?;
        if n == 0 {
            break;
        }
        if input.limit() == 0 {
            return Err(IMAGE);
        }
        hash.update(&buffer[..n]);
        out.write_all(&buffer[..n]).map_err(|_| IMAGE)?;
    }
    if input.limit() == limit + 1 {
        return Err(IMAGE);
    }
    Ok(super::source::hex(&hash.finalize()))
}

fn image(config: &Github, kernel: impl Write, initrd: impl Write) -> Result<Image> {
    let dir = config.review_image.as_ref().ok_or(IMAGE)?;
    Ok(Image {
        kernel: copy_digest(&dir.join("kernel"), 64 << 20, kernel)?,
        initrd: copy_digest(&dir.join("initrd"), 1536 << 20, initrd)?,
    })
}

pub(super) fn inspect(config: &Github) -> Result<Image> {
    image(config, std::io::sink(), std::io::sink())
}

// The kernel extracts only a fixed opaque file. Paths and bytes from the
// repository are parsed after dropping privileges inside the guest.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn append_bundle(mut out: impl Write, bundle: &[u8]) -> std::io::Result<()> {
    for (name, payload) in [("review.bundle", bundle), ("TRAILER!!!", &[][..])] {
        let length = name.len() + 1;
        write!(
            out,
            "070701{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
            1,
            0o100444,
            0,
            0,
            1,
            0,
            payload.len(),
            0,
            0,
            0,
            0,
            length,
            0
        )?;
        out.write_all(name.as_bytes())?;
        out.write_all(&[0; 4][..1 + (110 + length).next_multiple_of(4) - (110 + length)])?;
        out.write_all(payload)?;
        out.write_all(&[0; 3][..payload.len().next_multiple_of(4) - payload.len()])?;
    }
    Ok(())
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub(super) fn capture(
    _: &Github,
    _: &Image,
    _: &[u8],
    _: impl FnOnce() -> Result<()>,
) -> Result<Vec<u8>> {
    Err("Review guests require Linux x86-64 with KVM.")
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) fn capture(
    config: &Github,
    expected: &Image,
    bundle: &[u8],
    authorize: impl FnOnce() -> Result<()>,
) -> Result<Vec<u8>> {
    launch(config, expected, bundle, authorize, false, |cmd| {
        let result = crate::process::capture(cmd, std::time::Duration::from_secs(75), FRAME)
            .map_err(|_| RUN)?;
        if !result.status.success() || result.stdout.len() != FRAME {
            return Err(RUN);
        }
        Ok(result.stdout)
    })
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) fn launch<T>(
    config: &Github,
    expected: &Image,
    bundle: &[u8],
    authorize: impl FnOnce() -> Result<()>,
    interactive: bool,
    run: impl FnOnce(&mut std::process::Command) -> Result<T>,
) -> Result<T> {
    use std::{
        fs::File,
        io::Seek,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::process::CommandExt,
        },
        process::Command,
    };
    fn memory() -> Result<File> {
        // SAFETY: static C string, return value is checked before taking ownership.
        let fd = unsafe {
            libc::memfd_create(
                c"parcela-review".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        if fd < 0 {
            return Err(IMAGE);
        }
        // SAFETY: a successful memfd_create returns a new, owned file descriptor.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
    let mut kernel = memory()?;
    let mut initrd = memory()?;
    if image(config, &mut kernel, &mut initrd)? != *expected {
        return Err("Guest image changed. Inspect the pull request again.");
    }
    let padding = initrd.stream_position().map_err(|_| IMAGE)? % 4;
    initrd
        .write_all(&[0; 3][..((4 - padding) % 4) as usize])
        .map_err(|_| IMAGE)?;
    append_bundle(&mut initrd, bundle).map_err(|_| IMAGE)?;
    let fds = [kernel.as_raw_fd(), initrd.as_raw_fd()];
    for file in [&mut kernel, &mut initrd] {
        file.rewind().map_err(|_| IMAGE)?;
        let seals =
            libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
        // SAFETY: live descriptor, valid integer flags.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } != 0 {
            return Err(IMAGE);
        }
    }
    let mut cmd = Command::new("/usr/bin/bwrap");
    cmd.current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("HOME", "/tmp")
        .args([
            "--die-with-parent",
            "--new-session",
            "--unshare-all",
            "--unshare-user",
            "--disable-userns",
            "--ro-bind",
            "/usr/bin",
            "/usr/bin",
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
            "67108864",
            "--tmpfs",
            "/tmp",
        ]);
    for (fd, dest) in fds.into_iter().zip(["/kernel", "/initrd"]) {
        cmd.args(["--ro-bind-data", &fd.to_string(), dest]);
    }
    // Tests can use signed distro packages extracted into an isolated staging area.
    #[cfg(test)]
    let tools = std::env::var_os("PARCELA_TEST_QEMU_USR");
    #[cfg(not(test))]
    let tools: Option<std::ffi::OsString> = None;
    if let Some(dir) = &tools {
        cmd.arg("--ro-bind").arg(dir).arg("/emulator");
    } else {
        for dir in ["/usr/share/qemu", "/usr/share/seabios", "/usr/share/ipxe"] {
            if Path::new(dir).is_dir() {
                cmd.args(["--ro-bind", dir, dir]);
            }
        }
    }
    authorize()?;
    #[cfg(test)]
    if std::env::var_os("PARCELA_TEST_REVIEW_IMAGE")
        .map(std::path::PathBuf::from)
        .as_ref()
        != config.review_image.as_ref()
    {
        return Err(RUN);
    }
    let seconds = if interactive { 300 } else { 65 };
    let deadline = super::interactive::boottime()? + std::time::Duration::from_secs(seconds);
    cmd.args([
        "--remount-ro",
        "/",
        "--",
        "/usr/bin/python3",
        "-ISB",
        "-c",
        include_str!("watch.py"),
        &deadline.as_secs_f64().to_string(),
    ]);
    if tools.is_some() {
        cmd.args([
            "/usr/bin/env",
            "LD_LIBRARY_PATH=/emulator/lib",
            "/emulator/bin/qemu-system-x86_64",
            "-L",
            "/emulator/share/qemu",
        ]);
    } else {
        cmd.arg("/usr/bin/qemu-system-x86_64");
    }
    let channel = if interactive {
        "socket,id=shot,fd=0"
    } else {
        "file,path=/dev/stdout,id=shot"
    };
    let mut boot = String::from(
        "console=ttyS0 quiet panic=1 parcelareview systemd.firstboot=no systemd.condition_first_boot=no systemd.unit=parcela-check.service systemd.show_status=no",
    );
    if interactive {
        boot.push_str(" parcelainteractive");
    }
    cmd.args([
        "-nodefaults",
        "-no-user-config",
        "-no-reboot",
        "-display",
        "none",
        "-monitor",
        "none",
        "-serial",
        "null",
        "-nic",
        "none",
        "-machine",
        "accel=kvm",
        "-cpu",
        "host",
        "-m",
        "4096",
        "-smp",
        "2",
        "-sandbox",
        "on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny",
        "-device",
        "virtio-serial-pci",
        "-chardev",
        channel,
        "-device",
        "virtserialport,chardev=shot,name=review",
        "-kernel",
        "/kernel",
        "-initrd",
        "/initrd",
        "-append",
        &boot,
    ]);
    let parent = std::process::id();
    // SAFETY: only Linux syscalls in the forked child. Keep these
    // descriptors close-on-exec for every other process of the shared proxy.
    unsafe {
        cmd.pre_exec(move || {
            // Arm parent death *before* exec, then close the fork-to-prctl race.
            let core = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            let space = libc::rlimit {
                rlim_cur: 8 << 30,
                rlim_max: 8 << 30,
            };
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0
                || libc::setrlimit(libc::RLIMIT_CORE, &core) != 0
                || libc::setrlimit(libc::RLIMIT_AS, &space) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
            }
            for fd in fds {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    run(&mut cmd)
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an explicit offline KVM review image"]
    fn isolated_guest_screenshot() {
        let dir = std::env::var_os("PARCELA_TEST_REVIEW_IMAGE").unwrap();
        let cfg = Github {
            review_image: Some(dir.into()),
            ..Default::default()
        };
        let expected = inspect(&cfg).unwrap();
        let mut data = b"PARCELA1\n".to_vec();
        for (name, text) in [
            (
                "index.html",
                "<body><script>document.body.style.background='rgb(20,100,150)'</script></body>",
            ),
            (
                "parcela.yaml",
                "version: 1\nproject: review\nservices:\n  web:\n    http: {healthcheck: /}\n    command: caddy file-server --root . --listen 127.0.0.1:$PORT\n",
            ),
        ] {
            data.extend_from_slice(&(name.len() as u32).to_be_bytes());
            data.extend_from_slice(&(text.len() as u32).to_be_bytes());
            data.push(0);
            data.extend_from_slice(name.as_bytes());
            data.extend_from_slice(text.as_bytes());
        }
        let bytes = capture(&cfg, &expected, &data, || Ok(())).unwrap();
        assert!(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [20, 100, 150, 255])
        );
    }
}
