//! A lost response cannot distinguish a failed logout from one completed
//! just before a crash. Preserve the pinned receipt until the SDK confirms
//! it or the operator attests to removal of this exact installation device.
use super::{Journal, Machine, Receipt, files, helper};
use crate::machine::install::journal::Stage;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Removal {
    Pending,
    LoggedOut,
    OperatorConfirmed,
}

impl Receipt {
    fn prepare(&mut self, external: Option<&str>) -> Result<()> {
        if let Some(name) = external {
            ensure!(
                name == self.name,
                "confirmation does not match the enrolled device"
            );
            ensure!(
                self.removal == Some(Removal::Pending)
                    || self.removal == Some(Removal::OperatorConfirmed)
                    || self.device.is_none(),
                "try uninstall first to sign out the embedded device"
            );
            self.removal = Some(Removal::OperatorConfirmed);
        } else if self.removal.is_none() {
            self.removal = Some(Removal::Pending);
        }
        Ok(())
    }

    pub(in crate::machine::install) fn removal_report(&self) -> Value {
        json!({"enabled":false,"name":self.name,"device":self.device,"logout":self.removal,
        "next": match self.removal {
            Some(Removal::Pending) if self.device.is_none() =>
                "Enrollment incomplete. Recover the receipt before removal or independently confirm removal in the tailnet.",
            Some(Removal::Pending) =>
                "Uninstall contacts the tailnet to sign out this device even if disabled. Review Service assignments, DNS and the device record separately.",
            Some(Removal::OperatorConfirmed) =>
                "Device removal attested by the administrator. No SDK confirmation. Review Service assignments and DNS separately.",
            Some(Removal::LoggedOut) =>
                "Device signed out. Review the device record, Service assignments and DNS separately.",
            None => "No logout requested.",
        }})
    }
}

pub(in crate::machine::install) fn validate_removal(journal: &Journal) -> Result<()> {
    let Some(receipt) = journal.tailnet_enrollment.as_ref() else {
        return Ok(());
    };
    let removal = journal
        .pending
        .as_ref()
        .filter(|change| change.next.is_none());
    ensure!(
        receipt.removal.is_some() == removal.is_some()
            && (receipt.removal != Some(Removal::LoggedOut) || receipt.device.is_some())
            && !(removal.is_some_and(|change| change.stage == Stage::Applied)
                && receipt.removal == Some(Removal::Pending)),
        "inconsistent tailnet removal journal"
    );
    Ok(())
}

pub(in crate::machine::install) fn prepare_removal(
    journal: &mut Journal,
    external: Option<&str>,
    plan: bool,
) -> Result<()> {
    let Some(receipt) = journal.tailnet_enrollment.as_mut() else {
        ensure!(external.is_none(), "no enrolled tailnet device");
        return Ok(());
    };
    receipt.prepare(external)?;
    ensure!(
        plan || receipt.device.is_some() || receipt.removal == Some(Removal::OperatorConfirmed),
        "incomplete tailnet enrollment. Recover with install --enroll-tailnet without a key, or remove {} in the tailnet and attest with uninstall --confirm-removed-device {}",
        receipt.name,
        receipt.name
    );
    Ok(())
}

/// Called only after the maintenance fence is durable and the platform
/// has stopped the agents, edge and listeners. No private state may be
/// retired or installed document unlinked before the second durable save.
pub(in crate::machine::install) fn sign_out(journal: &mut Journal) -> Result<()> {
    validate_removal(journal)?;
    let Some(receipt) = journal.tailnet_enrollment.as_mut() else {
        return Ok(());
    };
    if receipt.removal != Some(Removal::Pending) {
        return Ok(());
    }
    let previous = journal
        .installed
        .as_ref()
        .context("missing device installation")?;
    let expected = receipt.device.as_ref().context("missing device receipt")?;
    let machine = &previous.machine;
    ensure!(
        files::installed_artifact(&previous.sha256)? && Machine::load()? == *machine,
        "restore the installed device helper and policy to confirm logout"
    );
    helper::run(machine.edge_uid, &receipt.name, helper::Task::Logout(expected), || {
        anyhow::bail!("cannot enroll a device during removal")
    }).with_context(|| format!(
        "logout of {} was not confirmed. Retry uninstall. Only after independently removing this device from the tailnet, use uninstall --confirm-removed-device {}",
        receipt.name, receipt.name
    ))?;
    receipt.removal = Some(Removal::LoggedOut);
    journal.save()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_is_only_for_the_pinned_uncertain_device() -> Result<()> {
        let mut receipt = Receipt::new(uuid::Uuid::new_v4())?;
        let name = receipt.name.clone();
        let mut incomplete = receipt.clone();
        assert!(incomplete.prepare(Some("other")).is_err());
        incomplete.prepare(Some(&name))?;
        assert!(incomplete.removal == Some(Removal::OperatorConfirmed));

        receipt.complete(parcela_tsnet::Identity {
            tailnet: "testing".into(),
            node: "host".into(),
            fqdn: format!("{name}.test.ts.net"),
            ips: vec!["100.98.1.1".parse()?],
        })?;
        assert!(receipt.prepare(Some(&name)).is_err());
        receipt.prepare(None)?;
        assert!(receipt.removal == Some(Removal::Pending));
        assert!(receipt.prepare(Some("stale")).is_err());
        let mut logged_out = receipt.clone();
        logged_out.removal = Some(Removal::LoggedOut);
        assert!(logged_out.prepare(Some(&name)).is_err());
        logged_out.prepare(None)?;
        assert_eq!(logged_out.removal_report()["logout"], "logged_out");
        receipt.prepare(Some(&name))?;
        receipt.prepare(None)?;
        assert_eq!(receipt.removal_report()["logout"], "operator_confirmed");
        Ok(())
    }
}
