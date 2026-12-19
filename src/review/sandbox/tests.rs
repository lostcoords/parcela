use super::*;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, Permissions},
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};
use tempfile::TempDir;

const LIFETIME: Duration = Duration::from_secs(60);
const EXE: &str = "bin/qemu-system-x86_64";

fn uid() -> u32 {
    // SAFETY: getuid takes no arguments.
    unsafe { libc::getuid() }
}

fn fixture() -> Result<(TempDir, String)> {
    let root = tempfile::tempdir()?;
    for dir in ["bin", "lib", "share/qemu"] {
        fs::create_dir_all(root.path().join(dir))?;
    }
    let binary = root.path().join(EXE);
    let bytes = b"synthetic identity, never executed";
    fs::write(&binary, bytes)?;
    fs::set_permissions(&binary, Permissions::from_mode(0o500))?;
    let pin = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((root, pin))
}

#[test]
fn requires_unprivileged_identity_absolute_path_and_bounded_pin() -> Result<()> {
    let (dir, pin) = fixture()?;
    let root = dir.path();
    assert!(Runtime::open(0, root, &pin, LIFETIME).is_err());
    assert!(Runtime::open(uid() + 1, root, &pin, LIFETIME).is_err());
    assert!(Runtime::open(uid(), Path::new("."), &pin, LIFETIME).is_err());
    assert!(Runtime::open(uid(), &root.join("bin/.."), &pin, LIFETIME).is_err());
    for digest in ["", &"0".repeat(64), &pin.to_uppercase(), &pin.repeat(2)] {
        assert!(Runtime::open(uid(), root, digest, LIFETIME).is_err());
    }
    for lifetime in [Duration::ZERO, Duration::from_secs(301)] {
        assert!(Runtime::open(uid(), root, &pin, lifetime).is_err());
    }
    Ok(())
}

#[test]
fn refuses_replacement_even_with_identical_executable_bytes() -> Result<()> {
    let (dir, pin) = fixture()?;
    let root = dir.path();
    if uid() == 0 {
        assert!(Runtime::open(uid(), root, &pin, LIFETIME).is_err());
        return Ok(());
    }
    let runtime = Runtime::open(uid(), root, &pin, LIFETIME)?;
    let exe = root.join(EXE);
    fs::copy(&exe, root.join("replacement"))?;
    fs::rename(root.join("replacement"), &exe)?;
    assert!(runtime.check().is_err());
    assert_eq!(
        runtime.probe().unwrap_err().to_string(),
        "review runtime changed or unsafe"
    );
    let runtime = Runtime::open(uid(), root, &pin, LIFETIME)?;
    fs::set_permissions(&exe, Permissions::from_mode(0o700))?;
    fs::write(&exe, b"modified")?;
    assert!(runtime.check().is_err());
    assert!(Runtime::open(uid(), root, &pin, LIFETIME).is_err());
    Ok(())
}

#[test]
fn rejects_redirected_runtime_and_untrusted_or_oversized_executable() -> Result<()> {
    let (dir, pin) = fixture()?;
    let root = dir.path();
    let open = || Runtime::open(uid(), root, &pin, LIFETIME);
    let original = open();
    let lib = root.join("lib");
    fs::rename(&lib, root.join("other"))?;
    symlink(root.join("other"), &lib)?;
    if uid() != 0 {
        assert!(original?.check().is_err());
    }
    assert!(open().is_err());
    fs::remove_file(&lib)?;
    fs::rename(root.join("other"), &lib)?;
    let exe = root.join(EXE);
    for mode in [0o400, 0o777, 0o4755, 0o2755] {
        fs::set_permissions(&exe, Permissions::from_mode(mode))?;
        assert!(open().is_err());
    }
    fs::set_permissions(&exe, Permissions::from_mode(0o700))?;
    File::create(&exe)?.set_len((128 << 20) + 1)?;
    assert!(open().is_err());
    Ok(())
}

#[test]
fn exec_exposes_only_allowed_descriptors_and_rechecks_the_boot_clock() -> Result<()> {
    use std::{io, os::unix::process::CommandExt, process::Command};
    let dir = tempfile::tempdir()?;
    let files = [(); 6].map(|_| File::open("/dev/null").unwrap());
    let allowed = files.each_ref().map(AsRawFd::as_raw_fd);
    let other = File::open("/dev/null")?;
    let hidden = other.as_raw_fd();
    let mut child = Command::new("/usr/bin/true");
    child.env_clear().current_dir(dir.path());
    // SAFETY: Simulate a descriptor inherited from the service manager
    // only in this child. All callbacks use async-signal-safe operations.
    unsafe {
        child.pre_exec(move || {
            if libc::fcntl(hidden, libc::F_SETFD, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command::restrict(
        &mut child,
        allowed.to_vec(),
        elapsed()? + Duration::from_secs(5),
    );
    // SAFETY: Inspect live, inherited file descriptors using fcntl only.
    unsafe {
        child.pre_exec(move || {
            if libc::fcntl(hidden, libc::F_GETFD) != libc::FD_CLOEXEC
                || allowed
                    .iter()
                    .any(|fd| libc::fcntl(*fd, libc::F_GETFD) != 0)
            {
                return Err(io::Error::from_raw_os_error(libc::EBADF));
            }
            Ok(())
        });
    }
    assert!(child.status()?.success());
    command::restrict(&mut child, allowed.to_vec(), Duration::ZERO);
    assert_eq!(
        child.status().unwrap_err().raw_os_error(),
        Some(libc::ETIMEDOUT)
    );
    Ok(())
}

#[test]
fn probe_mounts_the_runtime_without_guest_inputs_or_emulator_launch() -> Result<()> {
    if uid() == 0 {
        return Ok(());
    }
    let (root, pin) = fixture()?;
    let runtime = Runtime::open(uid(), root.path(), &pin, LIFETIME)?;
    let command = command::probe_command(&runtime, elapsed()? + LIFETIME)?;
    assert_eq!(command.get_program(), "/usr/bin/bwrap");
    let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
    let (mounts, probe) = args.split_at(args.iter().position(|arg| *arg == "--").unwrap());
    assert!(mounts.contains(&"--unshare-all"));
    assert!(mounts.contains(&"--disable-userns"));
    assert!(!mounts.contains(&"--proc") && !mounts.contains(&"/proc"));
    assert!(
        mounts
            .windows(3)
            .any(|args| args == ["--dev-bind", "/dev/kvm", "/dev/kvm"])
    );
    assert_eq!(
        mounts.iter().filter(|arg| **arg == "--ro-bind-fd").count(),
        3
    );
    assert!(!mounts.contains(&"--ro-bind-data"));
    assert!(matches!(probe, ["--", "/usr/bin/python3", "-ISB", "-c", _]));
    Ok(())
}

#[test]
fn probe_rejects_failure_and_reaps_timed_out_children() -> Result<()> {
    use std::{
        os::unix::process::ExitStatusExt,
        process::{Command, Stdio},
    };
    let dir = tempfile::tempdir()?;
    let deadline = elapsed()? + LIFETIME;
    let spawn = |program, args: &[&str]| {
        let mut command = Command::new(program);
        command
            .env_clear()
            .current_dir(dir.path())
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command::restrict(&mut command, vec![], deadline);
        command.spawn()
    };
    let mut failed = spawn("/usr/bin/false", &[])?;
    assert!(process::wait_for_probe(&mut failed, deadline).is_err());
    assert_eq!(failed.try_wait()?.unwrap().code(), Some(1));
    let mut stalled = spawn("/usr/bin/sleep", &["30"])?;
    assert!(process::wait_for_probe(&mut stalled, Duration::ZERO).is_err());
    assert_eq!(stalled.try_wait()?.unwrap().signal(), Some(libc::SIGKILL));
    Ok(())
}

#[test]
#[ignore = "requires unprivileged user namespaces, Bubblewrap and KVM"]
fn live_probe_checks_kvm_without_booting_a_guest() -> Result<()> {
    let (root, pin) = fixture()?;
    let open = || Runtime::open(uid(), root.path(), &pin, LIFETIME);
    assert!(open()?.probe().is_err(), "firmware absent");
    fs::write(root.path().join("share/qemu/bios-256k.bin"), b"fixture")?;
    open()?.probe()?;
    // The owner cannot execute this file even though one execute bit is set.
    fs::set_permissions(root.path().join(EXE), Permissions::from_mode(0o401))?;
    assert!(
        open()?.probe().is_err(),
        "emulator lacks execute permission"
    );
    Ok(())
}

#[tokio::test]
async fn retained_channel_deadlines_never_restart_after_expiration() -> Result<()> {
    let (sender, deadline) = watch::channel(elapsed()? + LIFETIME);
    let ended = approval_ended(deadline);
    tokio::pin!(ended);
    tokio::select! {
        biased;
        _ = &mut ended => panic!("unexpired approval"),
        _ = std::future::ready(()) => (),
    }
    sender.send(elapsed()?)?;
    tokio::time::timeout(Duration::from_secs(1), ended).await?;
    assert!(sender.send(elapsed()? + LIFETIME).is_err());
    Ok(())
}
