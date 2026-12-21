use crate::state::workspace::Role;
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeMap, path::Path};

/// The shared process environment has no routing or registry state.
pub(super) struct WorkspaceContext<'a> {
    pub id: &'a str,
    pub project_id: &'a str,
    pub role: Role,
    pub label: &'a str,
    pub source: &'a Path,
    pub generation: i64,
}

impl WorkspaceContext<'_> {
    pub fn variables(self, runtime: &Path) -> Result<BTreeMap<String, String>> {
        Ok(BTreeMap::from([
            ("PARCELA_PROJECT_ID".into(), self.project_id.into()),
            ("PARCELA_ROLE".into(), self.role.as_str().into()),
            ("PARCELA_ENVIRONMENT_ID".into(), self.id.into()),
            ("PARCELA_GENERATION".into(), self.generation.to_string()),
            (
                "PARCELA_RUNTIME_DIR".into(),
                runtime.to_str().context("non-UTF-8 runtime path")?.into(),
            ),
            (
                "PARCELA_DATA_DIR".into(),
                runtime
                    .join("data")
                    .to_str()
                    .context("non-UTF-8 runtime path")?
                    .into(),
            ),
            ("PARCELA_ENVIRONMENT_NAME".into(), self.label.into()),
            (
                "PARCELA_PRIMARY_DIR".into(),
                crate::project::config::main_checkout(self.source)
                    .unwrap_or_else(|| self.source.to_owned())
                    .to_str()
                    .context("non-UTF-8 checkout path")?
                    .into(),
            ),
            ("HOST".into(), "127.0.0.1".into()),
        ]))
    }
}

fn placeholder(value: &str) -> Option<(&str, &str, &str)> {
    let (prefix, reference) = value.split_once("${")?;
    let (name, rest) = reference.split_once('}')?;
    Some((prefix, name, rest))
}

/// Inspect only names in the declared templates. An input value may
/// contain literal dollar signs and is never itself a template.
pub(crate) fn referenced_names(mut value: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let (_, name, rest) = placeholder(value)?;
        value = rest;
        Some(name)
    })
    .filter(|name| crate::project::config::variable_name(name))
}

/// Insert `${NAME}` placeholders from `context`; an unknown placeholder is an error.
pub(crate) fn resolve(
    key: &str,
    value: &str,
    context: &BTreeMap<String, String>,
) -> Result<String> {
    // Expand only the template. Dollar signs in a resolved credential
    // are literal, regardless of the order of the environment keys.
    let mut resolved = String::new();
    let mut rest = value;
    let missing = || format!("unresolved placeholder in env {key}");
    while let Some((prefix, name, suffix)) = placeholder(rest) {
        let input = context.get(name).with_context(missing)?;
        ensure!(
            resolved.len() + prefix.len() + input.len() <= 128 * 1024,
            "expanded env {key} exceeds 128 KiB"
        );
        resolved.push_str(prefix);
        resolved.push_str(input);
        rest = suffix;
    }
    ensure!(!rest.contains("${"), "unresolved placeholder in env {key}");
    ensure!(
        resolved.len() + rest.len() <= 128 * 1024,
        "expanded env {key} exceeds 128 KiB"
    );
    resolved.push_str(rest);
    Ok(resolved)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_inputs_are_literal_and_bounded() {
        let context = BTreeMap::from([
            ("A".into(), "${B}".into()),
            ("B".into(), "secret".into()),
            ("LONG".into(), "x".repeat(65537)),
        ]);
        assert_eq!(
            resolve("X", "x${A}-${B}!", &context).unwrap(),
            "x${B}-secret!"
        );
        for invalid in ["${UNKNOWN}", "${B", "${LONG}${LONG}"] {
            assert!(resolve("X", invalid, &context).is_err());
        }
    }
}
