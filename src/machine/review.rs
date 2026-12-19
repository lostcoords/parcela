//! The installed review inbox has no execution authority. Only the separate
//! installed VM test build accepts an explicitly pinned launch policy.
pub(super) mod limits;

use super::{
    install, ipc,
    policy::{Machine, Review},
};
use crate::{
    process::Signals,
    review::{
        control::{Control, Endpoint},
        provision::ExecutionIssue,
    },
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

fn check_enrollment(machine_id: uuid::Uuid, review: &Review) -> Result<()> {
    current(machine_id, review)?;
    review.settings()?;
    Ok(())
}

pub(super) async fn run() -> Result<()> {
    let machine = Machine::load()?;
    let review = machine.review().context("reviews are disabled")?;
    ipc::role(&machine, review.uid)?;
    verify_groups(
        review.uid,
        &std::fs::read_to_string("/proc/thread-self/status")?,
    )?;
    current(machine.id, review)?;
    let signals = Signals::new()?;
    let assignment = review.assignment(&machine);
    let mut inputs = review.settings()?.load(&assignment)?;
    if inputs.execution.is_some() && limits::check().is_err() {
        inputs.execution = None;
        inputs.execution_issue = Some(ExecutionIssue::Limits);
    }
    check_enrollment(machine.id, review)?;
    if let Some(issue) = inputs.execution_issue {
        eprintln!("Private inbox only. {issue}.");
    }
    let enrolled = review.clone();
    let launches = inputs.execution.is_some();
    let check = move || {
        check_enrollment(machine.id, &enrolled)?;
        if launches {
            limits::check()?;
        }
        Ok(())
    };
    let service =
        Control::open_installed(inputs, Endpoint::new(assignment)?, check.clone()).await?;
    let mut next = tokio::time::Instant::now();
    let result = loop {
        if signals.received() != 0 {
            break Ok(());
        }
        if !service.healthy() {
            break Err(anyhow::anyhow!("private review service stopped"));
        }
        if tokio::time::Instant::now() >= next {
            if let Err(error) = check() {
                break Err(error);
            }
            next = tokio::time::Instant::now() + Duration::from_secs(2);
        }
        sleep(Duration::from_millis(150)).await;
    };
    service.shutdown().await?;
    result
}

// Group entries in /etc/group are not the credentials inherited by a
// process. Check all four kernel GIDs and every supplementary group too.
fn verify_groups(uid: u32, status: &str) -> Result<()> {
    let field = |name: &str| status.lines().find_map(|line| line.strip_prefix(name));
    let expected = uid.to_string();
    ensure!(
        uid != 0
            && field("Gid:")
                .is_some_and(|gids| gids.split_ascii_whitespace().eq([expected.as_str(); 4]))
            && field("Groups:")
                .is_some_and(|groups| groups.split_ascii_whitespace().all(|id| id == expected)),
        "unexpected review service groups"
    );
    Ok(())
}

#[test]
fn inherited_groups_and_saved_access_are_checked_before_reading_credentials() {
    let exact = "Gid:\t920\t920\t920\t920\nGroups:\t920\n";
    assert!(verify_groups(920, exact).is_ok());
    assert!(verify_groups(920, "Gid: 920 920 920 920\nGroups:\n").is_ok());
    for status in [
        "Gid: 920 920 920 920\n",
        "Gid: 920 920 920\nGroups:\n",
        "Gid: 920 920 0 920\nGroups: 920\n",
        "Gid: 920 920 920 0\nGroups: 920\n",
        "Gid: 920 920 920 920\nGroups: 920 12\n",
        "Gid: 920 920 920 920\nGroups: 0\n",
    ] {
        assert!(verify_groups(920, status).is_err());
    }
}
