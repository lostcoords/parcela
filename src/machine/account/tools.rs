//! Tool lookup belongs to a single checkout. The agent never adopts a
//! client's process environment, reads login scripts or runs a version manager.
use super::Target;
use crate::{machine::ipc, project::checkout::native_project_root, state::private};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    env,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const MAX_BYTES: usize = 32 * 1024;
const MAX_DIRS: usize = 128;
const FILE: &str = "tool-path.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalTools {
    source: PathBuf,
    path: String,
}

impl TerminalTools {
    /// Do not use the active project's tools for an unrelated -C or -w.
    /// The agent checks the registered path as well, including ID targets.
    pub(in crate::machine) fn capture(target: &Target) -> Option<Self> {
        let source = native_project_root(&env::current_dir().ok()?).ok()??;
        if matches!(target, Target::Path(selected) if *selected != source) {
            return None;
        }
        let path = env::var_os("PATH")?;
        Some(Self::from_path(source, &path))
    }

    fn from_path(source: PathBuf, value: &std::ffi::OsStr) -> Self {
        let mut dirs = Vec::new();
        for dir in env::split_paths(value).filter(|p| p.is_absolute()) {
            let Ok(physical) = dir.canonicalize() else {
                continue;
            };
            let Some(entry) = physical.to_str() else {
                continue;
            };
            if entry.contains(':')
                || entry.chars().any(char::is_control)
                || dirs.iter().any(|d| d == entry)
            {
                continue;
            }
            if trusted(&physical) {
                dirs.push(entry.to_owned());
                if dirs.len() > MAX_DIRS {
                    break;
                }
            }
        }
        // Report an unusable path only on a fresh start, and only when
        // the owner has not supplied an explicit alternative.
        let mut path = dirs.join(":");
        if path.len() > MAX_BYTES {
            path.clear();
        }
        Self { source, path }
    }

    pub(super) fn matches(&self, source: &Path) -> bool {
        self.source == source
    }

    pub(super) fn checked(&self) -> Result<&str> {
        ensure!(
            self.path.len() <= MAX_BYTES
                && !self.path.chars().any(char::is_control)
                && self.path.split(':').count() <= MAX_DIRS
                && env::split_paths(&self.path).all(|p| trusted(&p)),
            "tool_path_unavailable: restore the original tool directories for pending cleanup. For a stopped app, check PATH and run parcela up inside the checkout"
        );
        Ok(&self.path)
    }

    pub(super) fn load(root: &Path, source: &Path) -> Result<Option<Self>> {
        // JSON escaping and the source directory add to the size of PATH.
        let Some(bytes) = super::inputs::read_private(&root.join(FILE), MAX_BYTES * 3)? else {
            return Ok(None);
        };
        let tools: Self = serde_json::from_slice(&bytes).map_err(|_| {
            anyhow::anyhow!("invalid saved tool path, run parcela up inside this checkout")
        })?;
        ensure!(
            tools.matches(source),
            "tool_path_moved: run parcela up inside the moved checkout"
        );
        Ok(Some(tools))
    }

    pub(super) fn save(&self, root: &Path) -> Result<()> {
        private::write_json(&root.join(FILE), self)
    }
}

// Check physical components, including the leaf. Never put the current
// directory, another login's bin, or a shared writable tree on an app PATH.
fn trusted(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|c| !matches!(c, std::path::Component::ParentDir))
        && path.ancestors().all(|p| {
            let Ok(meta) = p.symlink_metadata() else {
                return false;
            };
            let allowed = meta.is_dir()
                && (meta.uid() == 0 || meta.uid() == ipc::uid())
                && meta.mode() & 0o002 == 0
                && (meta.mode() & 0o020 == 0 || (cfg!(target_os = "macos") && meta.gid() == 80));
            #[cfg(target_os = "macos")]
            {
                allowed && crate::machine::policy::macos::path_acl(p, None, false).is_ok()
            }
            #[cfg(not(target_os = "macos"))]
            {
                allowed
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::account::inputs::{self, Inputs};
    use serde_json::json;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn only_existing_physical_tool_directories_survive_in_order() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let link = temporary.path().join("alias");
        symlink("/usr/bin", &link)?;
        let dirs = format!(
            ":.:../bin:/tmp:/missing:{}:/usr/bin:/usr/sbin:/no-such/bin",
            link.display()
        );
        let tools = TerminalTools::from_path("/source".into(), dirs.as_ref());
        let mut order = vec![Path::new("/usr/bin").canonicalize()?];
        if let Ok(second) = Path::new("/usr/sbin").canonicalize()
            && second != order[0]
            && trusted(&second)
        {
            order.push(second);
        }
        assert_eq!(
            env::split_paths(tools.checked()?).collect::<Vec<_>>(),
            order
        );
        for path in [
            "",
            "relative",
            "/usr/bin:",
            "/usr/bin/../bin",
            "/tmp",
            "/usr/bin:/absent-parcela-test",
            "/usr/bin:\n",
        ] {
            let bad = TerminalTools {
                source: "/source".into(),
                path: path.into(),
            };
            assert!(bad.checked().is_err(), "accepted {path:?}");
        }
        Ok(())
    }

    #[test]
    fn saved_tools_are_bound_to_private_inputs_and_the_registered_source() -> Result<()> {
        let directory = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let root = directory.path();
        let source = Path::new("/checkout");
        let moved = Path::new("/updated");
        let path = root.join(FILE);
        let tools = TerminalTools::from_path(source.into(), "/usr/bin".as_ref());
        let initial = Inputs::resolve(root, source, Some(&tools))?;
        assert!(!path.exists());
        assert!(Inputs::resolve(root, moved, Some(&tools)).is_err());
        tools.save(root)?;
        let dashboard = Inputs::resolve(root, source, None)?;
        dashboard.check(&initial.fingerprint)?;
        assert_eq!(dashboard.launch.tool_path, initial.launch.tool_path);
        assert_eq!(
            dashboard.review(),
            json!({"set":[],"unset":[],"terminal_path":true})
        );
        assert!(Inputs::resolve(root, moved, None).is_err());
        let env = inputs::path(root);
        private::write_bytes(&env, br#"{"APP_ENV":"test"}"#)?;
        let edited = Inputs::resolve(root, source, None)?;
        assert!(edited.check(&initial.fingerprint).is_err());
        std::fs::remove_file(&path)?;
        assert!(
            Inputs::resolve(root, source, None)?
                .check(&edited.fingerprint)
                .is_err()
        );
        private::write_bytes(&path, b"bad-data")?;
        let err = Inputs::resolve(root, source, None)
            .err()
            .expect("invalid snapshot");
        assert!(!format!("{err:#}").contains("bad-data"));
        private::write_bytes(&env, br#"{"PATH":"/usr/bin"}"#)?;
        let overridden = Inputs::resolve(root, source, None)?;
        assert!(overridden.launch.tool_path.is_none());
        assert_eq!(overridden.review(), json!({"set":["PATH"],"unset":[]}));
        std::fs::remove_file(&env)?;
        std::fs::remove_file(&path)?;
        symlink(root.join("missing"), &path)?;
        assert!(Inputs::resolve(root, source, None).is_err());
        Ok(())
    }
}
