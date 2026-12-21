//! The machine and account boundaries of the native release candidate.
pub mod account;
pub mod checkout;
pub mod cli;
pub mod data;
pub mod edge;
pub mod install;
pub mod ipc;
pub mod policy;
#[cfg(test)]
pub(crate) mod schema;
mod startup;
pub mod trust;

#[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
mod review;

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub mod control;
