//! Dedicated Linux LAN ingress. Neither the local relay nor the macOS packet
//! filter redirect participates in this path. Never downgrade to a direct port.
#[cfg(not(target_os = "linux"))]
use anyhow::{Result, bail};
#[cfg(not(target_os = "linux"))]
use std::{
    net::Ipv4Addr,
    path::{Path, PathBuf},
};

#[cfg(target_os = "linux")]
mod dispatcher;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use dispatcher::run;
#[cfg(target_os = "linux")]
pub use linux::{install, socket, status, uninstall};

#[cfg(not(target_os = "linux"))]
pub fn socket(_ip: Ipv4Addr, _alias: &str) -> Result<PathBuf> {
    bail!("shared LAN requires a Linux systemd relay")
}

#[cfg(not(target_os = "linux"))]
pub fn install(_: &Path) -> Result<()> {
    bail!("shared LAN requires a Linux systemd relay")
}

#[cfg(not(target_os = "linux"))]
pub fn uninstall() -> Result<()> {
    bail!("shared LAN requires a Linux systemd relay")
}

#[cfg(not(target_os = "linux"))]
pub fn status() -> Option<serde_json::Value> {
    None
}
