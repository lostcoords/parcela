//! Static checks shared by native review, registration and launch. Never
//! consult the engine, the VCS, private inputs or project files here.
use super::{Compose, Manifest};
use anyhow::{Result, ensure};
use std::{
    collections::BTreeSet,
    path::{Component, Path},
};

#[cfg(test)]
mod schema;

const MAX_COMPOSE_SERVICES: usize = 8;
const MAX_COMPOSE_NAME: usize = 64;

impl Manifest {
    pub(crate) fn parse_native(text: &str) -> Result<Self> {
        let manifest = Self::parse_document(text, true)?;
        manifest.check_native_commands()?;
        manifest.native_compose()?;
        Ok(manifest)
    }

    fn declared_keys(&self) -> impl Iterator<Item = &str> {
        self.environment
            .keys()
            .chain(self.processes.values().flat_map(|p| p.env.keys()))
            .map(String::as_str)
    }

    pub(crate) fn check_native_commands(&self) -> Result<()> {
        ensure!(
            self.services.values().all(|service| !service.wildcard),
            "native routes require exact hostnames, wildcard services are unavailable"
        );
        ensure!(
            self.processes
                .values()
                .filter_map(|p| p.working_dir.as_deref())
                .all(|path| Path::new(path)
                    .components()
                    .all(|part| matches!(part, Component::CurDir | Component::Normal(_)))),
            "service working directories must be inside the checkout"
        );
        ensure!(
            !self
                .declared_keys()
                .any(|key| key == "COMPOSE_PROJECT_NAME"),
            "COMPOSE_PROJECT_NAME is bound to the workspace UUID"
        );
        Ok(())
    }

    pub(crate) fn native_compose(&self) -> Result<Option<(&str, &Compose)>> {
        let Some((name, process, spec)) = self
            .processes
            .iter()
            .find_map(|(name, process)| Some((name, process, process.compose.as_ref()?)))
        else {
            return Ok(None);
        };
        ensure!(
            cfg!(target_os = "linux"),
            "Compose dependencies require a Linux account"
        );
        ensure!(
            spec.routes.is_empty() && spec.ports.is_empty(),
            "compose_ports: published ports and HTTP forwarding are unavailable"
        );
        ensure!(
            process.depends_on.is_empty() && process.env.is_empty() && self.processes.len() > 1,
            "Compose needs a host command and must be an independent dependency without service env"
        );
        ensure!(
            !self.declared_keys().any(|key| key.starts_with("DOCKER_")
                || key.starts_with("COMPOSE_")
                || key.starts_with("PARCELA_COMPOSE_")),
            "set only DOCKER_HOST in private inputs, leave Compose identity to Parcela"
        );
        ensure!(
            Path::new(&spec.file).file_name().and_then(|v| v.to_str()) == Some(&spec.file),
            "place the Compose file at the checkout root"
        );
        spec.check_native_services()?;
        Ok(Some((name, spec)))
    }
}

impl Compose {
    pub(crate) fn id_variable(name: &str) -> String {
        format!(
            "PARCELA_COMPOSE_{}_ID",
            name.to_ascii_uppercase().replace(['-', '.'], "_")
        )
    }

    pub(crate) fn check_native_services(&self) -> Result<()> {
        let mut keys = BTreeSet::new();
        ensure!(
            (1..=MAX_COMPOSE_SERVICES).contains(&self.services.len())
                && self.services.iter().all(|key| key.len() <= MAX_COMPOSE_NAME
                    && crate::project::compose::service_name(key)
                    && keys.insert(Self::id_variable(key))),
            "declare up to eight Compose services with unique variable names"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_project_example_and_released_tasks_are_distinct() -> Result<()> {
        let example = include_str!("../../../examples/native/parcela.yaml");
        let plan = Manifest::parse_native(example)?;
        assert_eq!(plan.processes.len(), 1);
        assert_eq!(plan.default_service.as_deref(), Some("web"));
        for tasks in ["{}", "{test: {command: bin/test}}"] {
            let old = format!("{example}\ntasks: {tasks}\n");
            Manifest::parse(&old)?;
            let err = Manifest::parse_native(&old).unwrap_err();
            assert!(err.to_string().contains("remove tasks"));
        }
        Ok(())
    }

    #[test]
    fn unsupported_commands_stop_before_native_review_only() -> Result<()> {
        for fields in [
            "working_dir: ../outside",
            "env: {COMPOSE_PROJECT_NAME: other}",
        ] {
            let document = format!(
                "version: 1\nproject: shop\nservices:\n  server: {{command: serve, {fields}}}\n"
            );
            Manifest::parse(&document)?;
            assert!(Manifest::parse_native(&document).is_err(), "{fields}");
        }
        Ok(())
    }

    #[test]
    fn reject_incompatible_compose_before_suggesting_an_engine() -> Result<()> {
        for dependency in [
            "compose: {file: stack/docker.yml, services: [cache]}",
            "compose: {file: docker.yml, services: [cache]}, depends_on: [web]",
            "compose: {file: docker.yml, services: [cache]}, env: {MODE: local}",
            "compose: {file: docker.yml, services: [db-a, db_a]}",
            "compose: {file: docker.yml, http: {proxy: {port: 8000, healthcheck: /}}}",
        ] {
            let document = format!(
                "version: 1\nproject: shop\nservices:\n  web: {{command: serve}}\n  storage: {{{dependency}}}\n"
            );
            Manifest::parse(&document)?;
            assert!(Manifest::parse_native(&document).is_err(), "{dependency}");
        }
        Ok(())
    }
}
