//! Resolve the account's jj binary without relying on shell startup files.
use anyhow::{Result, ensure};
use std::{path::Path, process::Command};

// The Apple Silicon package prefix is not on the service PATH. Never add
// the whole prefix to the agent or to unrelated commands. In particular,
// do not run a second login's Homebrew installation as the enrolled user.
pub(super) fn dashboard_jj() -> Result<Command> {
    use crate::machine::policy;
    use std::os::unix::fs::MetadataExt;

    let installed = Path::new("/usr/local/bin/jj");
    if installed.symlink_metadata().is_ok_and(|m| m.is_file()) {
        policy::admin_file(installed)?;
        return Ok(Command::new(installed));
    }

    // Homebrew links bin/jj to Cellar/jj/<version>/bin/jj. Execute only
    // the checked physical target, with no shell or package manager lookup.
    // macOS administrators (group 80) can also maintain the Cellar itself.
    for prefix in [Path::new("/opt/homebrew"), Path::new("/usr/local")] {
        let Ok(target) = prefix.join("bin/jj").canonicalize() else {
            continue;
        };
        let cellar = prefix.join("Cellar");
        let Ok(relative) = target.strip_prefix(cellar.join("jj")) else {
            continue;
        };
        if relative.components().count() != 3 || !relative.ends_with("bin/jj") {
            continue;
        }
        for path in target.ancestors() {
            let meta = path.symlink_metadata()?;
            ensure!(
                trusted_entry(meta.uid(), meta.gid(), meta.mode(), path == cellar)
                    && if path == target {
                        meta.is_file() && meta.mode() & 0o6000 == 0
                    } else {
                        meta.is_dir()
                    },
                "unverified jj installation"
            );
            policy::macos::path_acl(path, None, false)?;
        }
        return Ok(Command::new(target));
    }
    anyhow::bail!("jj is unavailable to the account agent")
}

fn trusted_entry(owner: u32, group: u32, mode: u32, cellar: bool) -> bool {
    (owner == 0 || owner == crate::machine::ipc::uid())
        && mode & 0o002 == 0
        && (mode & 0o020 == 0 || (cellar && group == 80))
}

#[cfg(test)]
mod tests {
    use super::trusted_entry;
    #[test]
    fn only_the_cellar_allows_admin_group_writes() {
        let me = crate::machine::ipc::uid();
        let other = if me == 1 { 2 } else { 1 };
        assert!(trusted_entry(0, 0, 0o755, false));
        assert!(trusted_entry(me, 80, 0o775, true));
        assert!(!trusted_entry(me, 80, 0o775, false));
        assert!(!trusted_entry(me, 20, 0o775, true));
        assert!(!trusted_entry(me, 80, 0o777, true));
        assert!(!trusted_entry(other, 80, 0o755, false));
    }
}
