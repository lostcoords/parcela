//! Optional owner defaults for new local work. The agent never accepts an
//! alternate pathname from a project, a browser, or an invoking shell.
use crate::{machine::policy::Account, state::private};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{ErrorKind, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const LIMIT: u64 = 16 * 1024;
pub(super) const FILE: &str = "~/.config/parcela/config.yaml";

/// Optional private defaults read by the enrolled account agent.
#[derive(Deserialize)]
#[cfg_attr(
    test,
    derive(schemars::JsonSchema),
    schemars(title = "Parcela account settings")
)]
#[serde(deny_unknown_fields)]
struct Document {
    #[cfg_attr(test, schemars(extend("const" = 1)))]
    version: u32,
    /// Include pending and closing runs. Omit to use the operator's quota.
    #[serde(default, deserialize_with = "run_limit")]
    #[cfg_attr(test, schemars(with = "usize", range(min = 1, max = crate::machine::policy::MAX_RUNS)))]
    max_runs: Option<usize>,
    /// Choose where to keep data for new registrations. Existing workspaces keep their paths.
    #[serde(default)]
    data_location: Location,
}

// Omission inherits the operator quota. Explicit null is not a positive
// integer and must not silently disable the owner's limit.
fn run_limit<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<usize>, D::Error> {
    usize::deserialize(input).map(Some)
}

#[derive(Default, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema, serde::Serialize))]
#[serde(rename_all = "snake_case")]
enum Location {
    #[default]
    Installation,
    Home,
}

#[derive(Debug, Default)]
pub(in crate::machine) struct Settings {
    pub(super) data_home: Option<PathBuf>,
    pub(super) max_runs: Option<usize>,
    configured: bool,
}

impl Settings {
    pub(in crate::machine) fn load(account: &Account) -> Result<Self> {
        #[cfg(test)]
        if let Some(state) = &account.fixture_state {
            return Self::read(state, account.max_runs);
        }
        let home = account
            .home()
            .context("account_config: cannot resolve the enrolled home")?;
        Self::read(&home, account.max_runs)
    }

    fn read(home: &Path, ceiling: usize) -> Result<Self> {
        let mut path = home.to_owned();
        for part in ["", ".config", "parcela"] {
            if !part.is_empty() {
                path.push(part);
            }
            let meta = match path.symlink_metadata() {
                Err(e) if e.kind() == ErrorKind::NotFound && !part.is_empty() => {
                    return Ok(Self::default());
                }
                other => other
                    .context("account_config: cannot inspect the owner configuration directory")?,
            };
            // SAFETY: geteuid has no preconditions.
            ensure!(
                meta.is_dir()
                    && meta.uid() == unsafe { libc::geteuid() }
                    && meta.mode() & 0o022 == 0,
                "account_config: use owner-controlled directories for {FILE}"
            );
        }
        path.push("config.yaml");
        match path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            other => other.context("account_config: cannot inspect config.yaml")?,
        };
        let mut text = String::new();
        private::credential(&path)
            .map_err(|_| anyhow::anyhow!("account_config: use a private directory (0700) and owner file (0600) for {FILE}"))?
            .take(LIMIT + 1)
            .read_to_string(&mut text)
            .context("account_config: expected UTF-8 in config.yaml")?;
        ensure!(
            text.len() as u64 <= LIMIT,
            "account_config: {FILE} exceeds 16 KiB"
        );
        Self::parse(&text, home, ceiling)
    }

    fn parse(text: &str, home: &Path, ceiling: usize) -> Result<Self> {
        let options = serde_saphyr::options! {
            alias_limits: serde_saphyr::alias_limits! { max_total_replayed_events: 256 },
        };
        // A file from another tool or an old installation can contain
        // credentials. Don't include the YAML, values or parser diagnostics.
        let Ok(doc) = serde_saphyr::from_str_with_options::<Document>(text, options) else {
            bail!(
                "account_config: expected version 1 and optional max_runs (integer) or data_location (installation or home) in {FILE}"
            )
        };
        ensure!(
            doc.version == 1,
            "account_config: expected version 1 in {FILE}"
        );
        if let Some(limit) = doc.max_runs {
            ensure!(
                (1..=ceiling).contains(&limit),
                "account_config: max_runs must be between 1 and {ceiling} in {FILE}"
            );
        }
        let data_home = match doc.data_location {
            Location::Installation => None,
            Location::Home => {
                ensure!(
                    home.is_absolute() && home.canonicalize()? == home,
                    "account_config: data_location needs the physical account home"
                );
                Some(home.to_owned())
            }
        };
        Ok(Self {
            data_home,
            max_runs: doc.max_runs,
            configured: true,
        })
    }

    pub(super) fn report(&self, ceiling: usize) -> Value {
        json!({
            "status": if self.configured { "configured" } else { "default" },
            "path": FILE,
            "data_location": if self.data_home.is_some() { "home" } else { "installation" },
            "max_runs": self.max_runs.unwrap_or(ceiling),
            "personal_limit": self.max_runs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn native_schema_tracks_private_defaults() {
        let mut schema = serde_json::to_value(schemars::schema_for!(Document)).unwrap();
        // A missing limit inherits the quota. Explicit null is not a valid limit.
        schema["properties"]["max_runs"]
            .as_object_mut()
            .unwrap()
            .remove("default");
        crate::machine::schema::check("account-v1", schema);
    }

    #[test]
    fn documented_account_settings_match_the_parser() -> Result<()> {
        let guide = include_str!("../../../specs/native-installation.md");
        let (_, section) = guide
            .split_once("### Set personal limits and storage")
            .unwrap();
        let (_, yaml) = section.split_once("```yaml\n").unwrap();
        let (yaml, _) = yaml.split_once("\n```").unwrap();
        let home = tempfile::tempdir()?;
        let path = home.path().canonicalize()?;
        let settings = Settings::parse(yaml, &path, 2)?;
        assert_eq!(settings.data_home.as_ref(), Some(&path));
        assert_eq!(settings.max_runs, Some(1));
        Ok(())
    }

    #[test]
    fn only_a_private_owner_file_can_select_home_data_or_lower_the_limit() -> Result<()> {
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let home = dir.path().canonicalize()?;
        assert_eq!(Settings::read(&home, 4)?.report(4)["status"], "default");
        assert!(!home.join(".config").exists());
        let root = home.join(".config/parcela");
        private::directory(&root)?;
        let file = root.join("config.yaml");
        private::write_bytes(&file, b"version: 1\ndata_location: home\nmax_runs: 2\n")?;
        let settings = Settings::read(&home, 4)?;
        assert_eq!(settings.data_home.as_ref(), Some(&home));
        assert_eq!(settings.max_runs, Some(2));
        assert!(Settings::read(&home, 1).is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
        assert!(Settings::read(&home, 4).is_err());
        fs::remove_file(&file)?;
        symlink(home.join("missing"), &file)?;
        assert!(Settings::read(&home, 4).is_err());
        fs::rename(&root, home.join("original"))?;
        symlink(home.join("original"), &root)?;
        assert!(Settings::read(&home, 4).is_err());
        Ok(())
    }

    #[test]
    fn policy_and_invalid_values_are_rejected_without_echoing_the_owner_file() {
        for body in [
            "version: 2",
            "version: 1\nmax_runs: 0",
            "version: 1\nmax_runs: null",
            "version: 1\nmax_runs: 3",
            "version: 1\nmax_runs: 1\nmax_runs: 2",
            "version: 1\ndata_location: /secret",
            "version: 1\nsharing: secret",
            "version: 1\nserver: { listener: secret }",
        ] {
            let error = Settings::parse(body, Path::new("/"), 2).unwrap_err();
            assert!(!format!("{error:#}").contains("secret"));
        }
    }
}
