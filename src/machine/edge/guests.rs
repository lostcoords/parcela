//! The browsers that can open one app without asking again: every browser on
//! the owner's paired devices, and the ones the owner approved.
use super::{device::Devices, store::Store};
use crate::ingress::grant::{Guests, Known};
use anyhow::Result;
use uuid::Uuid;

pub(super) struct AppGuests {
    pub owner: Uuid,
    /// The app's permanent reservation. A new checkout starts without guests.
    pub binding: Uuid,
    pub devices: Devices,
    pub store: Store,
}

impl Guests for AppGuests {
    fn own(&self, peer: &str) -> bool {
        self.devices
            .read()
            .expect("paired devices")
            .contains(&(self.owner, peer.to_owned()))
    }

    fn known(&self) -> Result<Vec<Known>> {
        self.store.guests(self.binding)
    }

    fn remember(&self, browser: &Known) -> Result<()> {
        self.store.remember(self.binding, browser)
    }

    fn forget(&self, browser: &Known) -> Result<()> {
        self.store.forget(self.binding, browser)
    }
}
