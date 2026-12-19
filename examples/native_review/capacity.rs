//! The test controller never accepts repository, user or executable input.
//! A second trusted process uses the same private directory to exercise
//! contention and post-crash recovery without a long-lived system service.
use anyhow::{Context, Result, ensure};
use parcela::review::budget::{Approved, Budget, Phase, Reservation};
use sha2::{Digest, Sha256};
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
fn approved(run: Uuid, account: Uuid) -> Result<Approved> {
    let manifest = env::var("PARCELA_TEST_REVIEW_HASH")?;
    Ok(Approved {
        run,
        account,
        repository: 1,
        pull: 42,
        actor: 2,
        head: "a".repeat(40),
        base: "b".repeat(40),
        image: Sha256::digest(manifest.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    })
}
pub fn reserve(run: Uuid, account: Uuid) -> Result<Reservation> {
    Budget::open(&root()?)?
        .reserve(approved(run, account)?)?
        .context("another review already occupies this installation")
}
pub fn command() -> Result<bool> {
    let mut args = env::args().skip(1);
    let Some(action) = args.next().filter(|a| a.starts_with("--")) else {
        return Ok(false);
    };
    let dir = root()?;
    match action.as_str() {
        "--provision" => Budget::provision(&dir)?,
        "--idle" => ensure!(
            Budget::open(&dir)?.pending()?.is_none(),
            "review slot still occupied"
        ),
        "--busy" => {
            let budget = Budget::open(&dir)?;
            let decision = approved(Uuid::new_v4(), Uuid::new_v4())?;
            ensure!(
                budget.reserve(decision)?.is_none(),
                "a second account acquired the slot"
            );
            let record = budget.pending()?.context("missing audit")?;
            ensure!(matches!(record.phase, Phase::Running { .. }));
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
