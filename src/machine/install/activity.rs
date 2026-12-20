//! Only the administrator receives this diagnostic. Match the authenticated
//! active enrollment IDs against the installed policy, never a project or
//! the requested replacement policy.
use super::Machine;
use crate::machine::edge::maintenance::Scope;
use anyhow::Result;
use serde_json::Value;
use std::{collections::BTreeSet, fmt};
use uuid::Uuid;

#[derive(Debug)]
pub(in crate::machine) struct ActiveRuns {
    pub logins: Vec<String>,
    pub unknown: usize,
    pub preview: Option<Value>,
}

impl fmt::Display for ActiveRuns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "stop all affected runs before changing the installation."
        )?;
        if !self.logins.is_empty() {
            write!(
                f,
                " Ask the affected owners ({}) to check parcela status and run parcela down in each active checkout.",
                self.logins.join(", ")
            )?;
        }
        if self.unknown > 0 {
            write!(
                f,
                " The edge reports active enrollments absent from policy ({}). Check the installed policy and edge status.",
                self.unknown
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for ActiveRuns {}

pub(super) fn require_idle(
    scope: &Scope,
    mut active: BTreeSet<Uuid>,
    installed: &Machine,
    preview: Option<&Value>,
) -> Result<()> {
    active.retain(|id| scope.includes(*id));
    if active.is_empty() {
        return Ok(());
    }
    let mut logins: Vec<_> = installed
        .accounts
        .iter()
        .filter(|account| active.remove(&account.id))
        .map(|account| account.login.clone())
        .collect();
    logins.sort();
    Err(ActiveRuns {
        logins,
        unknown: active.len(),
        preview: preview.cloned(),
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::policy;
    use serde_json::json;

    #[test]
    fn an_unknown_active_enrollment_still_blocks_the_machine() -> Result<()> {
        let installed = policy::tests::fixture();
        let alice = installed.accounts[0].id;
        let unknown = Uuid::new_v4();
        let account = Scope::Accounts([alice].into());
        require_idle(&account, [unknown].into(), &installed, None)?;
        let preview = json!({"plan": true});
        for scope in [account, Scope::Machine, Scope::Uninstall] {
            let err = require_idle(&scope, [unknown, alice].into(), &installed, Some(&preview))
                .unwrap_err();
            let busy = err.downcast_ref::<ActiveRuns>().unwrap();
            assert_eq!(busy.logins, ["alice"]);
            assert_eq!(busy.unknown, usize::from(scope.includes(unknown)));
            assert_eq!(busy.preview.as_ref(), Some(&preview));
            assert!(!err.to_string().contains(&unknown.to_string()));
            require_idle(&scope, BTreeSet::new(), &installed, None)?;
        }
        assert!(require_idle(&Scope::Machine, [unknown].into(), &installed, None).is_err());
        Ok(())
    }
}
