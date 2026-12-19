//! The test controller never accepts repository, user or executable input.
//! A second trusted process uses the same private directory to exercise
//! contention and post-crash recovery without a long-lived system service.
use anyhow::{Context, Result, ensure};
use parcela::review::budget::{Approved, Budget, Phase, Reservation};
use std::{
    env,
    path::PathBuf,
    time::{Duration, Instant},
};
use uuid::Uuid;

fn root() -> Result<PathBuf> {
    let dir = PathBuf::from(
        env::var_os("PARCELA_TEST_REVIEW_BUDGET").context("missing private fixture directory")?,
    );
    ensure!(dir.is_absolute(), "expected absolute fixture path");
    Ok(dir)
}
pub fn reserve(decision: Approved) -> Result<Reservation> {
    Budget::open(&root()?)?
        .reserve(decision)?
        .context("another review already occupies this installation")
}
pub fn command() -> Result<bool> {
    let mut args = env::args().skip(1);
    let Some(action) = args.next().filter(|a| a.starts_with("--")) else {
        return Ok(false);
    };
    let dir = root()?;
    match action.as_str() {
        "--provision" => println!("{}", Budget::provision_pinned(&dir)?),
        "--idle" => ensure!(
            Budget::open(&dir)?.pending()?.is_none(),
            "review slot still occupied"
        ),
        "--busy" | "--reserved" => {
            let budget = Budget::open(&dir)?;
            let record = budget.pending()?.context("missing audit")?;
            let decision = Approved {
                confirm_by: parcela::review::boot_time()? + Duration::from_secs(60),
                run: Uuid::new_v4(),
                account: Uuid::new_v4(),
                ..record.approved.clone()
            };
            ensure!(
                budget.reserve(decision)?.is_none(),
                "a second account acquired the slot"
            );
            ensure!(matches!(
                (action.as_str(), record.phase),
                ("--busy", Phase::Running { .. }) | ("--reserved", Phase::Reserved)
            ));
            ensure!(
                budget.reconcile(record.approved.run).is_err(),
                "live controller was reconciled"
            );
        }
        "--recover" => {
            let run = Uuid::parse_str(&args.next().context("missing launch id")?)?;
            let budget = Budget::open(&dir)?;
            // The parent has observed the controller process exit and both
            // streams close. Wait for the kernel to reap the private sandbox.
            let end = Instant::now() + Duration::from_secs(3);
            while let Err(error) = budget.reconcile(run) {
                if Instant::now() >= end {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            ensure!(budget.pending()?.is_none());
        }
        _ => anyhow::bail!("unknown fixture action"),
    }
    Ok(true)
}

/// Simulate independent peer loss without withdrawing the channel first.
/// Pin the current fixture's exact recorded emulator before signalling it.
pub fn interrupt(run: Uuid) -> Result<()> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let pending = Budget::open(&root()?)?
        .pending()?
        .context("missing review")?;
    ensure!(pending.approved.run == run, "wrong review");
    let Phase::Running { emulator, .. } = pending.phase else {
        anyhow::bail!("missing emulator")
    };
    // SAFETY: pidfd_open takes integer arguments and returns an owned fd.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, emulator.pid, 0) };
    ensure!(fd >= 0, "missing review process");
    // SAFETY: pidfd_open succeeded and transferred ownership.
    let process = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    ensure!(emulator.alive(), "review process changed");
    // SAFETY: use the verified pidfd without a siginfo or flags.
    let result = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            process.as_raw_fd(),
            libc::SIGKILL,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    ensure!(result == 0, "guest interruption failed");
    Ok(())
}
