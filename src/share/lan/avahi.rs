//! The avahi-publish CLI always targets every interface. Use the stable
//! libavahi-client.so.3 API in the dedicated foreground publisher instead.
//! Load on demand so localhost usage has no Avahi runtime requirement.
use anyhow::{Context, Result, ensure};
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    net::Ipv4Addr,
    ptr,
};

type Handle = *mut c_void;
type Callback = extern "C" fn(Handle, c_int, Handle);

extern "C" fn changed(_: Handle, _: c_int, _: Handle) {}

pub(super) fn register(
    index: u32,
    name: &CStr,
    ip: Ipv4Addr,
    update: &mut dyn FnMut(bool) -> Result<()>,
) -> Result<()> {
    register_until(index, name, ip, &mut |confirmed| {
        update(confirmed)?;
        Ok(true)
    })
}

/// An explicit stop resets the group and waits for the daemon's response.
/// Avahi failures and name conflicts remain distinguishable from withdrawal.
pub(crate) fn register_until(
    index: u32,
    name: &CStr,
    ip: Ipv4Addr,
    update: &mut dyn FnMut(bool) -> Result<bool>,
) -> Result<()> {
    const RUNNING: c_int = 2;
    const ESTABLISHED: c_int = 2;
    const COLLISION: c_int = 3;
    const IPV4: c_int = 0;
    const UNIQUE: c_int = 1;
    // SAFETY: signatures match avahi-client/{client,publish}.h and
    // avahi-common/simple-watch.h. Each handle lives on this one publisher
    // thread and is freed before its parent, while the library is still loaded.
    unsafe {
        let lib = libloading::Library::new("libavahi-client.so.3")
            .context("--lan needs the Avahi client library")?;
        let create = lib.get::<extern "C" fn() -> Handle>(b"avahi_simple_poll_new")?;
        let poll_api = lib.get::<extern "C" fn(Handle) -> Handle>(b"avahi_simple_poll_get")?;
        let iterate =
            lib.get::<extern "C" fn(Handle, c_int) -> c_int>(b"avahi_simple_poll_iterate")?;
        let free_poll = lib.get::<extern "C" fn(Handle)>(b"avahi_simple_poll_free")?;
        let connect = lib
            .get::<extern "C" fn(Handle, c_int, Callback, Handle, *mut c_int) -> Handle>(
                b"avahi_client_new",
            )?;
        let state = lib.get::<extern "C" fn(Handle) -> c_int>(b"avahi_client_get_state")?;
        let free_client = lib.get::<extern "C" fn(Handle)>(b"avahi_client_free")?;
        let group =
            lib.get::<extern "C" fn(Handle, Callback, Handle) -> Handle>(b"avahi_entry_group_new")?;
        let add = lib.get::<extern "C" fn(
            Handle,
            c_int,
            c_int,
            c_int,
            *const c_char,
            u16,
            u16,
            u32,
            *const c_void,
            usize,
        ) -> c_int>(b"avahi_entry_group_add_record")?;
        let commit = lib.get::<extern "C" fn(Handle) -> c_int>(b"avahi_entry_group_commit")?;
        let reset = lib.get::<extern "C" fn(Handle) -> c_int>(b"avahi_entry_group_reset")?;
        let status = lib.get::<extern "C" fn(Handle) -> c_int>(b"avahi_entry_group_get_state")?;
        let poll = create();
        ensure!(!poll.is_null(), "create Avahi event loop");
        let client = connect(poll_api(poll), 0, changed, ptr::null_mut(), ptr::null_mut());
        let result = (|| {
            ensure!(
                !client.is_null() && state(client) == RUNNING,
                "Avahi daemon is not ready"
            );
            if !update(false)? {
                return Ok(());
            }
            let entry = group(client, changed, ptr::null_mut());
            ensure!(!entry.is_null(), "create Avahi name group");
            // Register a unique IN/A record. The address helper allows
            // multiple local owners for a hostname, hiding name conflicts.
            let addr = ip.octets();
            let result = add(
                entry,
                index.try_into()?,
                IPV4,
                UNIQUE,
                name.as_ptr(),
                1,
                1,
                120,
                addr.as_ptr().cast(),
                addr.len(),
            );
            ensure!(result != -8, super::Conflict);
            ensure!(result == 0, "Avahi refused address registration ({result})");
            if !update(false)? {
                return Ok(());
            }
            let result = commit(entry);
            ensure!(result != -8, super::Conflict);
            ensure!(result == 0, "Avahi refused to claim name");
            loop {
                ensure!(
                    iterate(poll, 250) == 0 && state(client) == RUNNING,
                    "Avahi disconnected"
                );
                let current = status(entry);
                ensure!(current != COLLISION, super::Conflict);
                ensure!(
                    (0..=ESTABLISHED).contains(&current),
                    "Avahi publisher failure"
                );
                if !update(current == ESTABLISHED)? {
                    ensure!(reset(entry) == 0, "Avahi withdrawal was not confirmed");
                    return Ok(());
                }
            }
        })();
        if !client.is_null() {
            free_client(client);
        }
        free_poll(poll);
        result
    }
}
