use super::key::Key;
use crate::machine::{
    ipc,
    policy::{
        EDGE_STATE, EXECUTABLE, Machine,
        tailnet::{device_directory, valid_device_name, validate_device},
    },
};
use anyhow::{Context, Result, ensure};
use parcela_tsnet::{Config, Device, Identity, Naming};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    net::Shutdown,
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::{
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::UnixStream,
            process::CommandExt,
        },
    },
    process::{Command, Stdio},
    time::Duration,
};

pub(super) enum Task<'a> {
    Enroll(Key),
    Recover,
    Logout(&'a Identity),
}

pub(super) fn run(
    uid: u32,
    name: &str,
    task: Task<'_>,
    reserve: impl FnOnce() -> Result<()>,
) -> Result<Identity> {
    ensure!(
        uid != 0 && valid_device_name(name),
        "invalid tailnet enrollment role or device name"
    );
    let (mut admin, edge) = UnixStream::pair()?;
    admin.set_read_timeout(Some(Duration::from_secs(50)))?;
    let mut command = Command::new(EXECUTABLE);
    command
        .args(["__enroll-tailnet", name])
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("TS_NO_LOGS_NO_SUPPORT", "true")
        .stdin(OwnedFd::from(edge))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: getpid takes no arguments. A thread exiting after fork
    // must not leave a key-consuming or sign-out worker orphaned.
    let parent = unsafe { libc::getpid() };
    // SAFETY: run only raw process syscalls between fork and exec. All
    // inherited descriptors except the private channel and /dev/null close.
    unsafe {
        command.pre_exec(move || {
            libc::umask(0o077);
            let zero = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::syscall(
                libc::SYS_close_range,
                3u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) < 0
                || libc::setrlimit(libc::RLIMIT_CORE, &zero) != 0
                || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                || libc::setgroups(0, std::ptr::null()) != 0
                || libc::setgid(uid) != 0
                || libc::setuid(uid) != 0
                // Credential changes clear the parent-death signal.
                || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0
            {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .context("cannot start dedicated tailnet enrollment")?;
    drop(command); // close the parent's duplicate of the edge endpoint
    let result = exchange(&mut admin, task, reserve);
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let id = result?;
    ensure!(status.success(), "tailnet device helper did not finish");
    Ok(id)
}

fn exchange(
    admin: &mut UnixStream,
    task: Task<'_>,
    reserve: impl FnOnce() -> Result<()>,
) -> Result<Identity> {
    let mut ready = [0u8; 1];
    admin
        .read_exact(&mut ready)
        .context("tailnet enrollment helper refused the installation")?;
    ensure!(ready == [1], "unexpected enrollment helper");
    let expected = match task {
        Task::Enroll(key) => {
            reserve()?;
            admin.write_all(b"E")?;
            admin.write_all(key.text().as_bytes())?;
            None
        }
        Task::Recover => {
            admin.write_all(b"R")?;
            None
        }
        Task::Logout(identity) => {
            reserve()?;
            admin.write_all(b"L")?;
            serde_json::to_writer(&mut *admin, identity)?;
            Some(identity)
        }
    };
    admin.shutdown(Shutdown::Write)?;
    let mut bytes = Vec::new();
    admin.take(4097).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 4096, "invalid device receipt");
    if let Some(expected) = expected {
        let returned: Identity = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("device logout not confirmed"))?;
        ensure!(&returned == expected, "unexpected device logout receipt");
        return Ok(returned);
    }
    serde_json::from_slice(&bytes).map_err(|_| {
        anyhow::anyhow!("tailnet enrollment incomplete. Retry without a key for offline recovery and verify the device in the tailnet")
    })
}

fn administrator(channel: &UnixStream) -> Result<()> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut size = size_of::<libc::ucred>() as libc::socklen_t;
    let mut death_signal: libc::c_int = 0;
    // SAFETY: the output buffers are initialized, writable and correctly sized.
    let authorized = unsafe {
        libc::getsockopt(
            channel.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut size,
        ) == 0
            && size as usize == size_of::<libc::ucred>()
            && cred.uid == 0
            && cred.pid == libc::getppid()
            && libc::prctl(libc::PR_GET_PDEATHSIG, &raw mut death_signal, 0, 0, 0) == 0
            && death_signal == libc::SIGKILL
            && libc::getgroups(0, std::ptr::null_mut()) == 0
            && libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) == 1
            && libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) == 0
    };
    ensure!(authorized, "unauthorized tailnet enrollment helper");
    Ok(())
}

pub(super) fn worker(name: &str) -> Result<()> {
    let mut channel = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    // Lock before the parent check. If a dying worker still has file
    // operations in flight, a replacement installer must not retire the
    // directory or install another device under the same pathname.
    let _lease = crate::state::private::Lock::shared(fs::File::open(EDGE_STATE)?)?;
    administrator(&channel)?;
    let machine = Machine::load()?;
    ipc::role(&machine, machine.edge_uid)?;
    ensure!(
        valid_device_name(name),
        "invalid tailnet enrollment request"
    );
    let config = Config {
        directory: device_directory(),
        name: name.to_owned(),
        names: Naming::Services,
        dashboard: false,
    };
    channel.write_all(&[1])?;
    let mut action = [0u8; 1];
    channel.read_exact(&mut action)?;
    let result = match action[0] {
        b'E' if machine.tailnet.is_none() => {
            let key = Key::read(&mut channel)?;
            // New enrollment never adopts a preexisting directory, even an
            // empty one. Clear the inherited setgid bit via the open handle.
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&config.directory)?;
            let dir = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(&config.directory)?;
            ensure!(
                dir.metadata()?.uid() == machine.edge_uid,
                "unexpected tailnet directory owner"
            );
            dir.set_permissions(fs::Permissions::from_mode(0o700))?;
            Device::enroll(&config, key.text())
        }
        b'R' if machine.tailnet.is_none() => Device::recorded_identity(&config),
        b'L' => {
            // Use the root journal pin even after policy was disabled.
            // Never request a listener, Service or certificate to sign out.
            let mut bytes = Vec::new();
            (&mut channel).take(4097).read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= 4096, "invalid device logout request");
            let expected: Identity = serde_json::from_slice(&bytes)?;
            validate_device(name, &expected)?;
            ensure!(
                machine
                    .tailnet
                    .as_ref()
                    .is_none_or(|active| active.name == name && active.device == expected),
                "policy device mismatch"
            );
            Device::open(&config, &expected)
                .and_then(Device::logout)
                .map(|()| expected)
        }
        _ => anyhow::bail!("unknown enrollment operation"),
    }
    .map_err(|_| anyhow::anyhow!("tailnet enrollment failed"))?;
    serde_json::to_writer(&mut channel, &result)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "tskey-auth-offline-test-only";

    #[test]
    fn simulated_exchange_requires_a_durable_attempt_before_key_delivery() -> Result<()> {
        let (mut admin, mut edge) = UnixStream::pair()?;
        assert!(
            administrator(&edge).is_err(),
            "same-process socket was accepted"
        );
        edge.write_all(&[1])?;
        let input = Key::read(KEY.as_bytes())?;
        let result = exchange(&mut admin, Task::Enroll(input), || {
            anyhow::bail!("receipt not durable")
        });
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("receipt not durable")
        );
        drop(admin);
        let mut bytes = Vec::new();
        edge.read_to_end(&mut bytes)?;
        assert!(bytes.is_empty());
        Ok(())
    }

    #[test]
    fn logout_requires_an_exact_response_and_never_sends_a_key() -> Result<()> {
        let expected = Identity {
            tailnet: "team".into(),
            node: "test-1".into(),
            fqdn: "test-1.team.ts.net".into(),
            ips: vec!["100.68.0.1".parse()?],
        };
        let mut wrong = expected.clone();
        wrong.node = "other".into();
        for reply in [None, Some(&wrong), Some(&expected)] {
            let (mut admin, mut edge) = UnixStream::pair()?;
            edge.write_all(&[1])?;
            if let Some(value) = reply {
                serde_json::to_writer(&mut edge, value)?;
            }
            edge.shutdown(Shutdown::Write)?;
            let result = exchange(&mut admin, Task::Logout(&expected), || Ok(()));
            assert_eq!(result.is_ok(), reply == Some(&expected));
            let mut sent = String::new();
            edge.read_to_string(&mut sent)?;
            assert_eq!(sent, format!("L{}", serde_json::to_string(&expected)?));
        }
        Ok(())
    }

    #[test]
    fn lost_reply_and_recovery_never_resend_a_key() -> Result<()> {
        for recover in [false, true] {
            let (mut admin, mut edge) = UnixStream::pair()?;
            edge.write_all(&[1])?;
            // Even a malformed response is never copied into diagnostics.
            edge.write_all(KEY.as_bytes())?;
            edge.shutdown(Shutdown::Write)?;
            let input = (!recover).then(|| Key::read(KEY.as_bytes())).transpose()?;
            let result = exchange(
                &mut admin,
                input.map_or(Task::Recover, Task::Enroll),
                || {
                    assert!(!recover);
                    Ok(())
                },
            );
            let error = format!("{:#}", result.unwrap_err());
            assert!(!error.contains(KEY) && error.contains("offline recovery"));
            let mut sent = String::new();
            edge.read_to_string(&mut sent)?;
            if recover {
                assert_eq!(sent, "R");
            } else {
                assert_eq!(sent, format!("E{KEY}"));
            }
        }
        Ok(())
    }
}
