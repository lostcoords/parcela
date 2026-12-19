//! The opt-in installed job can list private PRs. Launch stays disabled
//! until the independent authorization and installed isolation gates pass.
use super::{
    install, ipc,
    policy::{Machine, Review},
};
use crate::{
    process::Signals,
    review::control::{Control, Endpoint},
};
use anyhow::{Context, Result, ensure};
use std::time::Duration;
use tokio::time::sleep;

pub(super) fn current(machine_id: uuid::Uuid, review: &Review) -> Result<()> {
    let active = Machine::load()?;
    ensure!(
        active.id == machine_id
            && active.review() == Some(review)
            && install::review_uid()? == review.uid,
        "review enrollment changed"
    );
    Ok(())
}

pub(super) async fn run() -> Result<()> {
    let machine = Machine::load()?;
    let review = machine.review().context("reviews are disabled")?;
    ipc::role(&machine, review.uid)?;
    current(machine.id, review)?;
    let signals = Signals::new()?;
    let assignment = review.assignment(&machine);
    let inputs = review.settings()?.load(&assignment)?;
    let service = Control::open(
        inputs.policy,
        inputs.github,
        inputs.app,
        Endpoint::new(assignment)?,
        None,
    )
    .await?;
    let mut next = tokio::time::Instant::now();
    let result = loop {
        if signals.received() != 0 {
            break Ok(());
        }
        if !service.healthy() {
            break Err(anyhow::anyhow!("private review service stopped"));
        }
        if tokio::time::Instant::now() >= next {
            if let Err(error) = current(machine.id, review).and_then(|_| review.settings()) {
                break Err(error);
            }
            next = tokio::time::Instant::now() + Duration::from_secs(2);
        }
        sleep(Duration::from_millis(150)).await;
    };
    service.shutdown().await?;
    result
}
