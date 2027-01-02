//! On glibc, ELF preinit runs before constructors. The Go archive starts
//! threads in a constructor. Enumerating and closing supposedly inherited
//! descriptors from Rust main could close their live descriptors instead.
use std::{
    ffi::{CStr, c_char, c_int},
    sync::atomic::{AtomicBool, Ordering},
};

static CLOSED: AtomicBool = AtomicBool::new(false);
type Init = unsafe extern "C" fn(c_int, *const *const c_char, *const *const c_char);

#[used]
#[unsafe(link_section = ".preinit_array")]
static PREINIT: Init = early;

unsafe extern "C" fn early(argc: c_int, argv: *const *const c_char, env: *const *const c_char) {
    // SAFETY: glibc invokes the executable's preinitializers with argc,
    // argv and envp. No allocation, unwinding or access to Rust's runtime.
    let edge = argc == 2 && unsafe { CStr::from_ptr(*argv.add(1)) } == c"__edge";
    let mut first = 3u32;
    if edge {
        let mut entry = env;
        // SAFETY: envp is a null-terminated array of C strings.
        while let Some(text) = unsafe { (*entry).as_ref() } {
            let text = unsafe { CStr::from_ptr(text) };
            if let Some(count) = text.to_bytes().strip_prefix(b"LISTEN_FDS=") {
                first = 3 + sockets(count);
            }
            entry = unsafe { entry.add(1) };
        }
    }
    // SAFETY: close_range takes only integer arguments. All descriptors
    // above the stdio or activation range are inherited at this point.
    if unsafe { libc::syscall(libc::SYS_close_range, first, u32::MAX, 0u32) } == 0 {
        CLOSED.store(true, Ordering::Release);
    }
}

/// systemd hands over one pair, or two when 443 is on. Keep nothing else.
const fn sockets(count: &[u8]) -> u32 {
    match count {
        b"2" => 2,
        b"4" => 4,
        _ => 0,
    }
}

pub fn verify() -> std::io::Result<()> {
    if CLOSED.load(Ordering::Acquire) {
        return Ok(());
    }
    Err(std::io::Error::other(
        "embedded transport requires ELF preinitialization and close_range",
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_expected_sockets_survive() {
        assert_eq!(super::sockets(b"2"), 2);
        assert_eq!(super::sockets(b"4"), 4);
        for other in [&b""[..], b"1", b"6", b"44", b"-4"] {
            assert_eq!(super::sockets(other), 0);
        }
    }
}
