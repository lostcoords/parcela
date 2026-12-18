use std::path::Path;

pub fn write_loopback(dir: &Path) {
    std::fs::write(dir.join("loopback.py"), include_str!("loopback.py")).unwrap();
}
