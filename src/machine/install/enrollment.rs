//! An explicit, serialized operator action. Neither the ordinary installer
//! nor the long-lived edge receives an auth key. The durable attempt is the
//! point of no return. Even a lost reply may only trigger an offline lookup.
mod helper;
mod key;
mod logout;
pub(super) use logout::{prepare_removal, sign_out, validate_removal};

use super::{
    files::{self, Directory},
    journal::Journal,
    linux::identities::Identities,
    provision::installer_lock,
};
use crate::machine::{
    edge::maintenance::Fence,
    policy::{
        self, EDGE_STATE, Machine,
        tailnet::{device_directory, valid_device_name, validate_device},
    },
};
use anyhow::{Context, Result, ensure};
use parcela_tsnet::Identity;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs::File, io::Read, os::unix::fs::MetadataExt};
use uuid::Uuid;

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    installation: Uuid,
    name: String,
    device: Option<Identity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    removal: Option<logout::Removal>,
}

impl Receipt {
    fn new(installation: Uuid) -> Result<Self> {
        const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
        let mut random = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut random)?;
        let mut name = String::from("parcela-");
        name.extend(random.map(|b| char::from(ALPHABET[usize::from(b & 31)])));
        Ok(Self {
            installation,
            name,
            device: None,
            removal: None,
        })
    }

    fn complete(&mut self, identity: Identity) -> Result<()> {
        ensure!(self.device.is_none(), "tailnet device already enrolled");
        validate_device(&self.name, &identity)?;
        self.device = Some(identity);
        Ok(())
    }
}

pub(super) fn verify(receipt: Option<&Receipt>, machine: &Machine) -> Result<()> {
    if let Some(r) = receipt {
        ensure!(
            r.installation == machine.id && valid_device_name(&r.name),
            "invalid tailnet enrollment receipt"
        );
        if let Some(id) = &r.device {
            validate_device(&r.name, id)?;
        }
    }
    if let Some(t) = &machine.tailnet {
        ensure!(
            receipt.is_some_and(|r| r.name == t.name && r.device.as_ref() == Some(&t.device)),
            "tailnet device pin mismatch or incomplete enrollment. Check install --enroll-tailnet"
        );
    }
    Ok(())
}

/// The administrator verifies the path of the store, never its contents.
/// Device::open separately checks the SDK marker and the live identity.
pub(super) fn preflight(machine: &Machine) -> Result<()> {
    if let Some(t) = &machine.tailnet {
        let meta = std::fs::symlink_metadata(t.config().directory)
            .context("missing private tailnet state. Set tailnet: false before repair")?;
        ensure!(
            meta.is_dir() && meta.uid() == machine.edge_uid && meta.mode() & 0o7777 == 0o700,
            "invalid private tailnet directory. Set tailnet: false before repair"
        );
    }
    Ok(())
}

fn report(receipt: Option<&Receipt>, plan: bool, changed: bool, recovery: bool) -> Value {
    let device = receipt.and_then(|r| r.device.as_ref());
    json!({
        "schema":1,"operation":"enroll-tailnet","plan":plan,"changed":changed,
        "action":if recovery {"read-offline-record"} else if changed {"one-use-enrollment"} else {"show-receipt"},
        "name":receipt.map(|r|&r.name),"device":device,
        "certificate_visibility":"Public dashboard and Service certificates disclose the full DNS name in public Certificate Transparency logs. Enrollment requests no certificate.",
        "next":if device.is_some() {"Verify this identity independently in the tailnet before granting access with install --policy."}
            else if recovery {"Retry without a key to recover an interrupted result. Reconcile missing state with the tailnet administrator."}
            else {"Supply one single-use auth key via protected root stdin. Enrollment grants no dashboard or app access."}
    })
}

pub(super) fn operator(plan: bool) -> Result<Value> {
    // SAFETY: the kernel identity queries have no arguments.
    ensure!(
        unsafe { libc::geteuid() == 0 && libc::getuid() == 0 },
        "administrator privileges required for tailnet enrollment"
    );
    policy::require_installed_executable()?;
    let mut journal =
        Journal::read()?.context("install Parcela locally before enrolling a tailnet device")?;
    let current = journal
        .installed
        .as_ref()
        .context("missing local installation")?;
    let machine = &current.machine;
    ensure!(
        journal.pending.is_none()
            && Fence::read()?.is_none()
            && journal.roles_created
            && Machine::load()? == *machine
            && files::installed_artifact(&current.sha256)?
            && Directory::new(EDGE_STATE, machine.edge_uid, machine.issuer_uid, 0o2750)
                .present()?
            && Identities::load()?
                .prepare(journal.roles, Some(machine), false, &Default::default())?
                .is_empty(),
        "finish or repair the local installation before tailnet enrollment"
    );
    let previous = journal.tailnet_enrollment.as_ref();
    if previous.is_none() {
        // A marker outside our journal cannot be adopted, even when the
        // directory is empty. The edge still uses exclusive creation.
        ensure!(
            std::fs::symlink_metadata(device_directory())
                .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound),
            "unexpected existing tailnet state. Enrollment requires an unused private directory"
        );
    }
    let recover = previous.is_some_and(|r| r.device.is_none());
    let changed = previous.is_none() || recover;
    if plan || !changed {
        return Ok(report(previous, plan, changed, recover));
    }

    let _lock = installer_lock()?;
    ensure!(
        Journal::read()?.as_ref() == Some(&journal),
        "installation changed during enrollment preflight"
    );
    let uid = machine.edge_uid;
    let key = (!recover).then(key::protected_input).transpose()?;
    if !recover {
        journal.tailnet_enrollment = Some(Receipt::new(machine.id)?);
    }
    let name = &journal.tailnet_enrollment.as_ref().unwrap().name;
    let task = key.map_or(helper::Task::Recover, helper::Task::Enroll);
    let identity = helper::run(uid, name, task, || journal.save())?;
    journal
        .tailnet_enrollment
        .as_mut()
        .unwrap()
        .complete(identity)?;
    journal.save()?;
    Ok(report(
        journal.tailnet_enrollment.as_ref(),
        false,
        true,
        recover,
    ))
}

/// Invoked only in the short-lived, privilege-dropped subprocess.
pub(in crate::machine) fn worker(name: &str) -> Result<()> {
    helper::worker(name)
}

#[cfg(test)]
#[test]
fn interrupted_receipts_keep_the_name_and_accept_only_one_matching_device() -> Result<()> {
    let installation = Uuid::new_v4();
    let original = Receipt::new(installation)?;
    assert!(valid_device_name(&original.name));
    assert_ne!(original.name, Receipt::new(installation)?.name);
    let text = serde_json::to_string(&original)?;
    assert_eq!(
        report(Some(&original), true, true, true)["action"],
        "read-offline-record"
    );
    assert!(!text.contains("auth") && !text.contains("key"));
    let mut recovered: Receipt = serde_json::from_str(&text)?;
    let mut id = Identity {
        tailnet: "tail1".into(),
        node: "node1".into(),
        fqdn: "foreign.team.ts.net".into(),
        ips: vec!["100.98.1.2".parse()?],
    };
    assert!(recovered.complete(id.clone()).is_err());
    id.fqdn = format!("{}-2.team.ts.net", original.name);
    recovered.complete(id.clone())?;
    assert!(recovered.complete(id).is_err());
    assert_eq!(
        report(Some(&recovered), false, false, false)["action"],
        "show-receipt"
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn ordinary_process_cannot_plan_or_consume_enrollment_input() {
    // Even a root test runner is never our installed executable.
    assert_ne!(
        std::env::current_exe().unwrap(),
        std::path::Path::new(policy::EXECUTABLE)
    );
    // SAFETY: no-argument kernel identity queries.
    let expected = if unsafe { libc::getuid() == 0 && libc::geteuid() == 0 } {
        "run the installed"
    } else {
        "administrator privileges required"
    };
    for plan in [true, false] {
        assert!(operator(plan).unwrap_err().to_string().contains(expected));
    }
}
