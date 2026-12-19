//! Private GitHub review components. Neither CLI publishes a review route.
pub mod authority;
pub mod budget;
pub mod channel;
#[cfg(feature = "private-ingress")]
pub mod control;
#[cfg(test)]
pub(crate) mod fixture;
pub mod installation;
#[cfg(feature = "private-ingress")]
pub mod provision;
pub mod sandbox;
pub mod source;

/// Suspend-aware clock for the absolute deadlines exposed to the broker.
pub fn boot_time() -> std::io::Result<std::time::Duration> {
    crate::ingress::elapsed()
}
