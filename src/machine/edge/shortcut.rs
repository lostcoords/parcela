//! The shortcut selects an enrolled dashboard. Only the selected user service
//! can sign in a browser or carry out an operation.
use super::Machine;
use crate::ingress::{
    Registry,
    shortcut::{Choice, Target},
};
use crate::machine::policy::digest;
use anyhow::Result;
use std::sync::Arc;
use tokio::sync::watch;
use uuid::Uuid;

pub(crate) fn attach(
    registry: &Registry,
    primary: &Registry,
    policy: watch::Receiver<Arc<Machine>>,
    certificate: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<()> {
    registry.dashboard_shortcut(primary, move |choice| {
        if !certificate() {
            return Target::Unavailable;
        }
        select(&policy.borrow(), choice)
    })
}

// Remember a preference, never a grant. Bind it to the installation and
// enrollment so recycling a login or changing the default cannot transfer it.
fn preference(installation: Uuid, enrollment: Uuid) -> String {
    digest(format!("parcela-dashboard-choice-v1/{installation}/{enrollment}").as_bytes())
}

fn select(machine: &Machine, choice: Choice<'_>) -> Target {
    let mut accounts = machine.accounts.iter().filter(|a| a.enabled);
    let selected = match choice {
        Choice::Default => {
            let first = accounts.next();
            if accounts.next().is_some() {
                return Target::Choose;
            }
            first
        }
        Choice::Saved(value) => {
            let Some(account) = accounts.find(|a| preference(machine.id, a.id) == value) else {
                return Target::Choose;
            };
            Some(account)
        }
        Choice::Account(alias) => accounts.find(|a| a.alias == alias),
    };
    match selected {
        Some(a) => Target::Open(a.id, preference(machine.id, a.id)),
        None => Target::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::policy::tests::fixture;

    #[test]
    fn choice_tracks_enrollment_not_display_name_or_online_count() {
        let mut machine = fixture();
        let Target::Open(alice, saved) = select(&machine, Choice::Default) else {
            panic!("one user")
        };
        let mut bob = machine.accounts[0].clone();
        bob.id = Uuid::new_v4();
        bob.uid += 1;
        bob.alias = "bob".into();
        machine.accounts.push(bob);
        assert!(matches!(select(&machine, Choice::Default), Target::Choose));
        assert!(matches!(
            select(&machine, Choice::Account("unknown")),
            Target::Unavailable
        ));
        assert!(
            matches!(select(&machine, Choice::Account("bob")), Target::Open(id, _) if id != alice)
        );
        machine.accounts[0].alias = "alice-renamed".into();
        assert!(
            matches!(select(&machine, Choice::Saved(&saved)), Target::Open(id, _) if id == alice)
        );
        machine.accounts[0].enabled = false;
        assert!(matches!(select(&machine, Choice::Default), Target::Open(id, _) if id != alice));
        assert!(matches!(
            select(&machine, Choice::Saved(&saved)),
            Target::Choose
        ));
        machine.accounts[0].enabled = true;
        machine.accounts[0].id = Uuid::new_v4();
        assert!(matches!(
            select(&machine, Choice::Saved(&saved)),
            Target::Choose
        ));
        machine.accounts[0].id = alice;
        machine.id = Uuid::new_v4();
        assert!(matches!(
            select(&machine, Choice::Saved(&saved)),
            Target::Choose
        ));
    }

    #[test]
    fn only_the_installation_can_authorize_the_shortcut_certificate() -> Result<()> {
        use crate::{ingress::shortcut::HOST, machine::edge::store::authorized};
        let machine = fixture();
        assert!(authorized(&machine, HOST, machine.id)?);
        assert!(!authorized(&machine, HOST, machine.accounts[0].id)?);
        assert!(!authorized(&machine, HOST, Uuid::new_v4())?);
        Ok(())
    }
}
