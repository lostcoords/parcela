//! Both the unit generator and the review service use these ceilings.
//! The kernel files, not the requested systemd properties, prove enforcement.
use anyhow::{Result, ensure};
use std::{fs, path::Path};

pub(in crate::machine) const JOB: &str = "parcela-review.service";
pub(in crate::machine) const MEMORY_MIB: u64 = 2304;
pub(in crate::machine) const TASKS: u64 = 128;
pub(in crate::machine) const CPU_PERCENT: u64 = 200;

pub(super) fn check() -> Result<()> {
    let expected = format!("system.slice/{JOB}");
    // SAFETY: getppid only reads the caller's parent process ID.
    ensure!(
        unsafe { libc::getppid() == 1 }
            && fs::read_to_string("/proc/self/cgroup")?.trim() == format!("0::/{expected}"),
        "the review service must run in its system unit"
    );
    verify(&Path::new("/sys/fs/cgroup").join(expected))
}

fn verify(group: &Path) -> Result<()> {
    let read = |name| fs::read_to_string(group.join(name));
    let value = |name| -> Result<u64> { Ok(read(name)?.trim().parse()?) };
    let cpu = read("cpu.max")?;
    let mut parts = cpu.split_ascii_whitespace();
    let quota = parts.next().unwrap_or_default().parse::<u64>()?;
    let period = parts.next().unwrap_or_default().parse::<u64>()?;
    ensure!(
        parts.next().is_none()
            && quota > 0
            && period > 0
            && u128::from(quota) * 100 <= u128::from(period) * u128::from(CPU_PERCENT)
            && (1..=TASKS).contains(&value("pids.max")?)
            && (1..=MEMORY_MIB * 1024 * 1024).contains(&value("memory.max")?)
            && value("memory.swap.max")? == 0,
        "review resource limits unavailable"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_unlimited_or_relaxed_controller_is_not_a_vm_budget() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let files = [
            ("cpu.max", "200000 100000\n", "200001 100000\n"),
            ("pids.max", "128\n", "129\n"),
            ("memory.max", "2415919104\n", "2415919105\n"),
            ("memory.swap.max", "0\n", "1\n"),
        ];
        for (name, valid, _) in files {
            fs::write(root.join(name), valid)?;
        }
        verify(root)?;
        for (name, valid, excessive) in files {
            let path = root.join(name);
            fs::remove_file(&path)?;
            assert!(verify(root).is_err(), "missing {name}");
            for bad in ["max\n", "", excessive] {
                fs::write(&path, bad)?;
                assert!(verify(root).is_err(), "{name} {bad}");
            }
            fs::write(&path, valid)?;
        }
        for bad in [
            "max 100000",
            "0 0",
            "1 0",
            "1 2 3",
            "18446744073709551615 1",
        ] {
            fs::write(root.join("cpu.max"), bad)?;
            assert!(verify(root).is_err(), "{bad}");
        }
        fs::write(root.join("cpu.max"), "50000 100000")?;
        verify(root)
    }
}
