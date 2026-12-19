use std::path::{Path, PathBuf};

/// These behaviors run against the real reference proxy. An absent backend
/// must fail the individual test, even outside the full CI suite.
#[track_caller]
pub fn require_caddy(tools: &[&str]) -> PathBuf {
    let caddy =
        parcela::process::on_path("caddy").expect("Caddy reference test requires caddy on PATH");
    for tool in tools {
        assert!(
            parcela::process::on_path(tool).is_some(),
            "Caddy reference test requires {tool} on PATH"
        );
    }
    caddy
}

pub fn write_loopback(dir: &Path) {
    std::fs::write(dir.join("loopback.py"), include_str!("loopback.py")).unwrap();
}
