//! Only enrollment IDs and pins belong in machine.yaml.
use super::Machine;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub uid: u32,
    pub grant: Uuid,
    pub account: Uuid,
    pub control: String,
    pub peers_sha256: String,
    pub settings_sha256: String,
    /// The edge and service sandbox receive this only when the operator
    /// explicitly selected both a VM policy and a separate preview site.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_zone: Option<String>,
}

impl Machine {
    pub fn review(&self) -> Option<&Review> {
        self.tailnet.as_ref()?.review.as_ref()
    }
}

use super::{Naming, Tailnet, admin_file, digest};
use crate::{
    ingress::tailnet::Reviews,
    review::{
        control::{
            Assignment,
            device::{self, Allowed},
        },
        provision::Settings,
    },
};
use anyhow::{Result, ensure};
use std::{io::Read, os::unix::fs::MetadataExt, path::Path};

pub(in crate::machine) const DIR: &str = "/etc/parcela/review";
pub(in crate::machine) const SETTINGS: &str = "/etc/parcela/review/settings.json";
pub(in crate::machine) const PEERS: &str = "/etc/parcela/review/peers.json";
pub(in crate::machine) const MAX_BYTES: usize = 32 * 1024;

impl Review {
    // A Cargo feature alone, including --all-features, cannot enable a
    // real installation. Only the staged synthetic SDK, provider and test
    // issuer build substitutes this test predicate in its temporary tree.
    pub(in crate::machine) const VM_BUILD: bool = cfg!(all(test, feature = "native-review-vm"));

    pub(in crate::machine) fn execution_enabled(&self) -> bool {
        self.preview_zone.is_some()
    }

    pub(in crate::machine) fn assignment(&self, machine: &Machine) -> Assignment {
        Assignment {
            installation: machine.id,
            revision: self.grant,
            account: self.account,
            control: self.control.clone(),
            edge_uid: machine.edge_uid,
            review_uid: self.uid,
        }
    }

    pub(super) fn validate(&self, machine: &Machine, tailnet: &Tailnet) -> Result<()> {
        let valid_pin = |pin: &str| {
            pin.len() == 64
                && pin
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        };
        ensure!(
            (!self.execution_enabled() || Self::VM_BUILD)
                && tailnet.names == Naming::Domains
                && (1..=999).contains(&self.uid)
                && self.uid != machine.edge_uid
                && self.uid != machine.issuer_uid
                && machine
                    .accounts
                    .iter()
                    .all(|a| ![a.uid, a.gid, a.proof_gid].contains(&self.uid))
                && machine
                    .accounts
                    .iter()
                    .any(|a| a.id == self.account && a.enabled)
                && !self.grant.is_nil()
                && self.grant != machine.id
                && !machine.accounts.iter().any(|a| a.id == self.grant)
                && !tailnet
                    .dashboard
                    .grants()
                    .values()
                    .any(|id| *id == self.grant)
                && valid_pin(&self.settings_sha256)
                && valid_pin(&self.peers_sha256),
            "invalid private review enrollment"
        );
        Reviews::validate_sites(
            &self.control,
            self.preview_zone.as_deref(),
            tailnet.zones.values().map(|z| z.suffix.as_str()),
        )
    }

    pub(in crate::machine) fn peers(&self, edge_uid: u32) -> Result<Allowed> {
        let allowed = read(PEERS, edge_uid, &self.peers_sha256)?;
        device::validate(&allowed)?;
        Ok(allowed)
    }

    pub(in crate::machine) fn settings(&self) -> Result<Settings> {
        let settings: Settings = read(SETTINGS, self.uid, &self.settings_sha256)?;
        ensure!(
            settings.execution.is_some() == self.execution_enabled()
                && (!self.execution_enabled() || Self::VM_BUILD),
            "review service capability does not match the installed policy"
        );
        Ok(settings)
    }
}

fn read<T: serde::de::DeserializeOwned>(path: &str, group: u32, pin: &str) -> Result<T> {
    let file = admin_file(Path::new(path))?;
    let m = file.metadata()?;
    ensure!(
        m.gid() == group && m.mode() & 0o7777 == 0o440,
        "wrong review document audience"
    );
    let mut bytes = Vec::new();
    file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_BYTES && digest(&bytes) == pin,
        "review document changed"
    );
    serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid review document"))
}
