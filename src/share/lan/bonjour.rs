//! Register a single unique, interface-scoped IPv4 record with macOS
//! mDNSResponder. DNSServiceRegisterRecord never renames conflicting records.
use anyhow::{Result, ensure};
use std::{
    ffi::{CStr, c_char, c_void},
    net::Ipv4Addr,
    ptr,
};
type Handle = *mut c_void;
type Callback = extern "C" fn(Handle, Handle, u32, i32, Handle);

// macOS exposes DNSService* through libSystem, already linked by Rust.
unsafe extern "C" {
    fn DNSServiceCreateConnection(service: *mut Handle) -> i32;
    fn DNSServiceRefSockFD(service: Handle) -> i32;
    fn DNSServiceProcessResult(service: Handle) -> i32;
    fn DNSServiceRefDeallocate(service: Handle);
    fn DNSServiceRegisterRecord(
        service: Handle,
        record: *mut Handle,
        flags: u32,
        index: u32,
        name: *const c_char,
        rrtype: u16,
        rrclass: u16,
        len: u16,
        data: *const c_void,
        ttl: u32,
        callback: Callback,
        context: Handle,
    ) -> i32;
}

extern "C" fn changed(_: Handle, _: Handle, _: u32, error: i32, context: Handle) {
    // SAFETY: the single-threaded event loop retains this status until
    // the registration is released. The callback runs inside ProcessResult.
    unsafe {
        *context.cast::<Option<i32>>() = Some(error);
    }
}

pub(super) fn register(
    index: u32,
    name: &CStr,
    ip: Ipv4Addr,
    update: &mut dyn FnMut(bool) -> Result<()>,
) -> Result<()> {
    let mut service = ptr::null_mut();
    let mut status: Option<i32> = None;
    let mut record = ptr::null_mut();
    // SAFETY: dns_sd.h signatures, service lifetime and callback are confined
    // to this thread. No callbacks run after DNSServiceRefDeallocate.
    unsafe {
        ensure!(
            DNSServiceCreateConnection(&mut service) == 0,
            "connect to mDNSResponder"
        );
        let result = (|| {
            let mut fd = libc::pollfd {
                fd: DNSServiceRefSockFD(service),
                events: libc::POLLIN,
                revents: 0,
            };
            ensure!(fd.fd >= 0, "invalid Bonjour descriptor");
            let data = ip.octets();
            let err = DNSServiceRegisterRecord(
                service,
                &mut record,
                0x20,
                index,
                name.as_ptr(),
                1,
                1,
                4,
                data.as_ptr().cast(),
                0,
                changed,
                ptr::addr_of_mut!(status).cast(),
            );
            ensure!(err != -65548, super::Conflict);
            ensure!(err == 0, "Bonjour refused address registration ({err})");
            loop {
                let count = libc::poll(&mut fd, 1, 250);
                ensure!(count >= 0, "Bonjour polling failed");
                if count > 0 {
                    ensure!(
                        DNSServiceProcessResult(service) == 0,
                        "Bonjour disconnected"
                    );
                }
                if let Some(error) = status {
                    ensure!(error != -65548, super::Conflict);
                    ensure!(
                        error == 0,
                        "Bonjour name conflict or registration error ({error})"
                    );
                }
                update(status == Some(0))?;
            }
        })();
        DNSServiceRefDeallocate(service);
        result
    }
}
