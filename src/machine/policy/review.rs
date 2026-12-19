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
    pub zone: String,
    pub peers_sha256: String,
    pub settings_sha256: String,
}

impl Machine {
    pub fn review(&self) -> Option<&Review> {
        self.tailnet.as_ref()?.review.as_ref()
    }
}
