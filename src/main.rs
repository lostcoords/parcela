use parcela::machine::cli;

#[cfg(all(feature = "native-tailnet", target_os = "linux"))]
mod early;

#[cfg(all(
    feature = "native-tailnet",
    target_os = "linux",
    not(target_env = "gnu")
))]
compile_error!("the Linux archive currently requires glibc preinitialization");

fn main() {
    // Only the installed edge accepts two sockets from systemd. It verifies
    // their ownership, address, type, count and mode before the first accept.
    // launchd supplies its sockets later through launch_activate_socket.
    #[cfg(all(feature = "native-tailnet", target_os = "linux"))]
    let clean = early::verify();
    #[cfg(not(all(feature = "native-tailnet", target_os = "linux")))]
    let activated = cfg!(target_os = "linux") && std::env::args_os().skip(1).eq(["__edge"]);
    #[cfg(not(all(feature = "native-tailnet", target_os = "linux")))]
    let clean = close_inherited_descriptors(match std::env::var("LISTEN_FDS").as_deref() {
        // One pair of listeners, or two when 443 is on.
        Ok("2") if activated => 4,
        Ok("4") if activated => 6,
        _ => 2,
    });
    if let Err(error) = clean {
        parcela::paint::Paint::note(&format!("cannot release inherited descriptors: {error}"));
        std::process::exit(1);
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if std::env::args_os().skip(1).eq(["__native-command"]) {
        parcela::environment::native::run_command();
    }
    cli::main();
}

#[cfg(not(all(feature = "native-tailnet", target_os = "linux")))]
fn close_inherited_descriptors(keep_through: i32) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let directory = "/dev/fd";
    #[cfg(target_os = "linux")]
    let directory = "/proc/self/fd";
    let mut descriptors = Vec::new();
    for entry in std::fs::read_dir(directory)? {
        if let Some(fd) = entry?
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
            && fd > keep_through
        {
            descriptors.push(fd);
        }
    }
    // Before starting threads, release only this process's inherited copies. A caller's transient
    // listener must not survive inside Parcela. Ordinary commands accept stdio only.
    for descriptor in descriptors {
        // SAFETY: no threads or new descriptor allocations race this startup cleanup.
        unsafe {
            libc::close(descriptor);
        }
    }
    Ok(())
}
