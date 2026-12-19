//! Local PKI. Administrator maintenance, signing and TLS terminate under
//! different OS identities. Only public keys and certificates cross the IPC.
//!
//! The edge provisions a cache slot per *authorized* reservation, before
//! advertising it. Removing the slot also detaches any in-progress renewal.
//! TLS handshakes never consult the issuer, disk or the reservation database.
mod authority;
mod cache;
mod files;
mod ipc;
mod verify;

pub(crate) use authority::inspect_intermediate;
pub use authority::{Anchor, Signer, provision, rotate_intermediate};
pub use cache::{Certificates, Slot, Status};
pub use ipc::Client;
#[cfg(feature = "private-ingress")]
pub(super) use verify::external_name;
pub use verify::{Certificate, Operator, Scope};

use crate::project::config::dns_label;
use anyhow::{Result, ensure};

fn local_name(name: &str) -> Result<()> {
    let Some((label, suffix)) = name.split_once('.') else {
        anyhow::bail!("expected a local application or dashboard name");
    };
    ensure!(
        matches!(suffix, "localhost" | "local") && dns_label(label).is_ok(),
        "invalid local certificate name"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
