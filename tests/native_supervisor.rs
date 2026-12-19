//! Exercise the actual binary's private entrypoint as well as the native
//! graph tests in the library. No project or machine setup is required.
#![cfg(any(target_os = "linux", target_os = "macos"))]

#[cfg(not(feature = "native"))]
#[test]
fn released_cli_rejects_the_native_command_protocol() {
    let dir = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_parcela"))
        .current_dir(dir.path())
        .env_clear()
        .env("HOME", dir.path())
        .env("DO_NOT_TRACK", "1")
        .env("PARCELA_NO_TRUST", "1")
        .env("PARCELA_NO_UPDATE", "1")
        .arg("__native-command")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unrecognized subcommand"));
}

#[cfg(feature = "native")]
use std::{
    io::{Read, Write},
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Command, Stdio},
};

#[cfg(feature = "native")]
#[test]
fn private_command_requires_an_isolated_session_and_a_complete_job() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let mut approved = serde_json::json!({
        "script": r#"test -z "${PARENT_ONLY-}" && test ! -t 0 && echo "$VALUE" >ran"#,
        "env": {"VALUE": "authorized"},
        "directory": dir.path().canonicalize().unwrap(),
    });
    let job = serde_json::to_vec(&approved).unwrap();
    let invoke = |isolated: bool, input: &[u8]| {
        let (mut socket, gate) = UnixStream::pair().unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_parcela"));
        command
            .current_dir(dir.path())
            .env_clear()
            .env("PARENT_ONLY", "secret")
            .arg0(format!("parcela-command-{}", uuid::Uuid::new_v4()))
            .arg("__native-command")
            .stdin(OwnedFd::from(gate))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if isolated {
            // SAFETY: both calls operate only on the forked child, with
            // scalar arguments. No locks or allocations occur before exec.
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    #[cfg(target_os = "linux")]
                    if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        let mut child = command.spawn().unwrap();
        drop(command);
        let mut ready = [0];
        if socket.read_exact(&mut ready).is_ok() {
            assert_eq!(&ready, b"R");
            socket.write_all(input).unwrap();
        }
        drop(socket);
        child.wait().unwrap().code()
    };
    assert_eq!(invoke(false, &job), Some(125));
    assert_eq!(invoke(true, &[]), Some(125));
    assert_eq!(invoke(true, &job[..job.len() - 1]), Some(125));
    approved["directory"] = "/".into();
    assert_eq!(
        invoke(true, &serde_json::to_vec(&approved).unwrap()),
        Some(125)
    );
    assert!(!marker.exists());
    // SAFETY: getuid takes no arguments.
    if unsafe { libc::getuid() } == 0 {
        assert_eq!(invoke(true, &job), Some(125));
        assert!(!marker.exists());
    } else {
        assert_eq!(invoke(true, &job), Some(0));
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "authorized\n");
    }
}
