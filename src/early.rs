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

unsafe extern "C" fn early(argc: c_int, argv: *const *const c_char, _env: *const *const c_char) {
    // SAFETY: glibc invokes the executable's preinitializers with argc,
    // argv and envp. No allocation, unwinding or access to Rust's runtime.
    let edge = argc == 2 && unsafe { CStr::from_ptr(*argv.add(1)) } == c"__edge";
    let first = if edge { 5u32 } else { 3u32 };
    // SAFETY: close_range takes only integer arguments. All descriptors
    // above the stdio or activation range are inherited at this point.
    if unsafe { libc::syscall(libc::SYS_close_range, first, u32::MAX, 0u32) } == 0 {
        CLOSED.store(true, Ordering::Release);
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
