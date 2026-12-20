//! Private inputs belong to an enrollment and an immutable checkout ID.
//! Neither the project nor the browser selects the credential file. Its
//! values go directly to the owner's in-memory graph, never into run.json.
use super::TerminalTools;
use crate::{environment::native, machine::policy, state::private};
use anyhow::{Context, Result, ensure};
use serde::de::{Deserializer, Error, MapAccess, Visitor};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fmt,
    io::Read,
    path::{Path, PathBuf},
};

const LIMIT: usize = 32 * 1024;
const MAX_VARIABLES: usize = 128;
const MAX_NAME: usize = 128;
const RESERVED: &[&str] = &[
    "PORT",
    "HOST",
    "COMPOSE_PROJECT_NAME",
    "HOME",
    "TMPDIR",
    "XDG_CACHE_HOME",
    "PWD",
];

pub(super) fn path(root: &Path) -> PathBuf {
    root.join("environment.json")
}

#[derive(Default)]
pub(super) struct Inputs {
    pub fingerprint: Option<String>,
    pub launch: native::Inputs,
}

type Variables = BTreeMap<String, Option<String>>;

struct Object;

impl<'de> Visitor<'de> for Object {
    type Value = Variables;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("variable names with string or null values")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Variables, M::Error> {
        let mut values = Variables::new();
        while let Some((key, value)) = map.next_entry::<String, Option<String>>()? {
            if values.insert(key, value).is_some() {
                return Err(M::Error::custom("duplicate variable"));
            }
        }
        Ok(values)
    }
}

pub(super) fn read_private(path: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    match path.symlink_metadata() {
        Ok(_) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let file = private::credential(path).with_context(|| {
        format!(
            "{} must be a private file owned by this account (mode 600)",
            path.display()
        )
    })?;
    #[cfg(target_os = "macos")]
    policy::macos::file_acl(&file, None, false)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= limit,
        "{} exceeds {} KiB",
        path.display(),
        limit / 1024
    );
    Ok(Some(bytes))
}

impl Inputs {
    pub fn resolve(root: &Path, source: &Path, terminal: Option<&TerminalTools>) -> Result<Self> {
        let mut inputs = Self::load(root)?;
        if inputs.launch.environment.contains_key("PATH") {
            return Ok(inputs);
        }
        let saved;
        let tools = if let Some(tools) = terminal {
            ensure!(
                tools.matches(source),
                "tool path does not belong to this checkout"
            );
            tools
        } else {
            saved = TerminalTools::load(root, source)?;
            let Some(tools) = &saved else {
                return Ok(inputs);
            };
            tools
        };
        inputs.launch.tool_path = Some(tools.checked()?.to_owned());
        // The run record gets only the digest. Recheck both sources before
        // launching anything, including a delayed dashboard confirmation.
        inputs.fingerprint = Some(policy::digest(&serde_json::to_vec(&(
            inputs.fingerprint,
            tools,
        ))?));
        Ok(inputs)
    }

    fn load(root: &Path) -> Result<Self> {
        let path = path(root);
        let Some(bytes) = read_private(&path, LIMIT)? else {
            return Ok(Self::default());
        };
        Self::parse(&bytes).with_context(|| format!("invalid private inputs in {}", path.display()))
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= LIMIT, "environment.json exceeds 32 KiB");
        // A parser error can quote a supplied value. Do not propagate it
        // into diagnostics or the dashboard.
        let mut parser = serde_json::Deserializer::from_slice(bytes);
        let values = parser
            .deserialize_map(Object)
            .and_then(|map| parser.end().map(|_| map))
            .map_err(|_| {
                anyhow::anyhow!("expected a JSON object of unique names with string or null values")
            })?;
        ensure!(
            values.len() <= MAX_VARIABLES,
            "at most {MAX_VARIABLES} private inputs"
        );
        for (key, value) in &values {
            ensure!(
                key.len() <= MAX_NAME && crate::project::config::variable_name(key),
                "invalid environment variable name"
            );
            ensure!(
                !key.starts_with("PARCELA_") && !RESERVED.contains(&key.as_str()),
                "{key} is set by Parcela"
            );
            ensure!(
                value.as_deref().is_none_or(|v| !v.contains('\0')),
                "{key} contains NUL"
            );
            if key == "PATH" {
                let path = value
                    .as_deref()
                    .context("PATH must be an absolute tool search path")?;
                ensure!(
                    std::env::split_paths(path).all(|p| p.is_absolute() && p.is_dir()),
                    "PATH contains a missing or relative tool directory"
                );
            }
        }
        Ok(Self {
            fingerprint: Some(policy::digest(bytes)),
            launch: native::Inputs {
                environment: values,
                ..Default::default()
            },
        })
    }

    pub fn check(&self, expected: &Option<String>) -> Result<()> {
        ensure!(
            &self.fingerprint == expected,
            "environment_changed: review the private inputs and start a new run"
        );
        Ok(())
    }

    pub fn review(&self) -> Value {
        let (set, unset): (Vec<_>, Vec<_>) = self
            .launch
            .environment
            .keys()
            .partition(|k| self.launch.environment[*k].is_some());
        let mut review = json!({"set": set, "unset": unset});
        if self.launch.tool_path.is_some() {
            review["terminal_path"] = true.into();
        }
        review
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn native_schema_describes_inputs_without_reading_any_values() {
        let mut schema = json!(schemars::schema_for!(Variables));
        schema["title"] = "Parcela private workspace inputs".into();
        schema["description"] = "Owner-only environment.json. Use literal strings to set variables and null to unset them. Keep the file under 32 KiB.".into();
        schema["maxProperties"] = MAX_VARIABLES.into();
        schema["propertyNames"] = json!({
            "pattern": "^[a-zA-Z_][a-zA-Z0-9_]*$",
            "maxLength": MAX_NAME,
            "not": {"anyOf": [{"pattern": "^PARCELA_"}, {"enum": RESERVED}]}
        });
        schema["additionalProperties"]["pattern"] = json!(r"^[^\u0000]*$");
        schema["properties"]["PATH"] = json!({
            "type": "string", "pattern": r"^/[^:\u0000]*(?::/[^:\u0000]*)*$",
            "description": "Colon-separated list of existing absolute tool directories."
        });
        crate::machine::schema::check("inputs-v1", schema);
    }

    #[test]
    fn only_names_are_displayed_and_even_an_edit_to_one_value_requires_review() -> Result<()> {
        let first =
            Inputs::parse(br#"{"PATH":"/usr/bin:/bin","SESSION_KEY":"secret","OMIT":null}"#)?;
        assert_eq!(
            first.review(),
            json!({"set":["PATH","SESSION_KEY"],"unset":["OMIT"]})
        );
        first.check(&first.fingerprint)?;
        let next = Inputs::parse(br#"{"PATH":"/usr/bin:/bin","SESSION_KEY":"other","OMIT":null}"#)?;
        assert!(next.check(&first.fingerprint).is_err());
        assert!(Inputs::default().check(&first.fingerprint).is_err());
        Ok(())
    }

    #[test]
    fn refuse_invalid_inputs_without_quoting_private_values() {
        for text in [
            r#"{"DUP":"secret","DUP":null}"#,
            r#"{"N":["secret"]}"#,
            r#"{"0N":"secret"}"#,
            r#"{"PATH":"secret:/bin"}"#,
            r#"{"PATH":"/bin:"}"#,
            r#"{"N":"secret\u0000"}"#,
            r#"{"PORT":"secret"}"#,
            r#"{"PARCELA_URL":null}"#,
            r#"{"N":null} "secret""#,
            r#"{"COMPOSE_PROJECT_NAME":"secret"}"#,
        ] {
            let error = Inputs::parse(text.as_bytes()).err().expect("invalid input");
            assert!(!format!("{error:#}").contains("secret"));
        }
        assert!(Inputs::parse(&vec![b' '; LIMIT + 1]).is_err());
    }

    #[test]
    fn credentials_must_not_follow_links_or_permit_another_reader() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("private");
        private::directory(&root)?;
        assert!(Inputs::load(&root)?.fingerprint.is_none());
        let input = path(&root);
        private::write_bytes(&input, b"{}")?;
        assert!(Inputs::load(&root)?.fingerprint.is_some());
        fs::set_permissions(&input, fs::Permissions::from_mode(0o640))?;
        assert!(Inputs::load(&root).is_err());
        fs::set_permissions(&input, fs::Permissions::from_mode(0o600))?;
        let copy = dir.path().join("copy");
        fs::hard_link(&input, &copy)?;
        assert!(Inputs::load(&root).is_err());
        fs::remove_file(&input)?;
        symlink(copy, &input)?;
        assert!(Inputs::load(&root).is_err());
        Ok(())
    }
}
