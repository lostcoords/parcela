//! Parcela's Rust control plane. The released CLI still uses Caddy while the native
//! ingress passes its release gates. `environment::supervisor` runs each environment.
//!
//! - `project`: what a checkout declares, and its VCS checkouts and data.
//! - `state`: durable machine state: the registry, port leases, host settings, private files.
//! - `environment`: one environment's run: its owner, process graph, control socket and logs.
//! - `ingress`: native TLS termination, request policy, publications and stream cancellation.
//! - `proxy`: the shared proxy: Caddy routes, the daemon, the dashboard and the badge injector.
//! - `share`: LAN, Tailscale and domain sharing for one run.
pub mod environment;
#[cfg(test)]
mod fuzz;
pub mod http;
pub mod ingress;
pub mod machine;
pub mod paint;
pub mod process;
pub mod project;
pub mod proxy;
pub mod share;
pub mod state;

#[cfg(all(feature = "native", target_os = "linux", target_arch = "x86_64"))]
pub mod review;
