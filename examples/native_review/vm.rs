//! Synthetic controller and locally pinned test runtime. Production callers
//! obtain the dedicated UID, runtime and digest from administrator policy.
use super::control::Control;
use anyhow::{Context, Result};
use parcela::review::{
    authority::Launch,
    budget::Reservation,
    sandbox::{Guest, Runtime},
};
use std::{env, path::PathBuf, sync::Arc, time::Duration};

pub async fn start_until(
    controller: Arc<Control>,
    decision: Launch,
    slot: Reservation,
    cancel: impl Future<Output = Result<()>>,
    started: impl FnOnce(),
) -> Result<Option<Guest>> {
    let setup = || {
        let emulator = PathBuf::from(env::var_os("PARCELA_TEST_QEMU_USR").context("missing QEMU")?);
        // SAFETY: getuid has no arguments.
        let uid = unsafe { libc::getuid() };
        Runtime::open(
            uid,
            &emulator,
            &env::var("PARCELA_TEST_QEMU_HASH")?,
            Duration::from_secs(60),
        )
    };
    setup()
        .map_err(|cause| slot.failed_start(cause))?
        .start_until(
            decision,
            slot,
            move |decision, slot| controller.boot(decision, slot),
            cancel,
            started,
        )
        .await
}
