#[cfg(not(feature = "native"))]
mod cli;
#[cfg(feature = "native")]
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
    let activated = cfg!(all(target_os = "linux", feature = "native"))
        && std::env::args_os().skip(1).eq(["__edge"]);
    #[cfg(not(all(feature = "native-tailnet", target_os = "linux")))]
    let clean = close_inherited_descriptors(if activated { 4 } else { 2 });
    if let Err(error) = clean {
        parcela::paint::Paint::note(&format!("cannot release inherited descriptors: {error}"));
        std::process::exit(1);
    }
    #[cfg(all(feature = "native", any(target_os = "linux", target_os = "macos")))]
    if std::env::args_os().skip(1).eq(["__native-command"]) {
        parcela::environment::native::run_command();
    }
    // Socket activation passes the listening socket on stdin. Bypass all
    // account setup, project discovery, config, update checks and logging.
    #[cfg(all(target_os = "linux", not(feature = "native")))]
    if std::env::args_os().skip(1).eq(["__shared-lan"]) {
        if let Err(error) = parcela::proxy::relay::shared::run() {
            eprintln!("shared LAN relay: {error:#}");
            std::process::exit(1);
        }
        return;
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
    // listener must not survive inside Parcela or Caddy. Ordinary commands accept stdio only.
    for descriptor in descriptors {
        // SAFETY: no threads or new descriptor allocations race this startup cleanup.
        unsafe {
            libc::close(descriptor);
        }
    }
    Ok(())
}
