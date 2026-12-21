//! One process list for saved owner reports and both status commands.
use super::{ExitIssue, ServiceExit, State, Supervisor};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProcessList {
    pub(crate) services: Vec<Service>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Service {
    #[serde(deserialize_with = "service_name")]
    name: String,
    status: ServiceState,
    pid: Option<NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exit_issue: Option<ExitIssue>,
    restartable: bool,
}

impl Service {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn restartable(&self) -> bool {
        self.restartable
    }

    pub(crate) fn restarting(&mut self) {
        self.restartable = false;
        if matches!(self.status, ServiceState::Exited | ServiceState::Completed) {
            self.status = ServiceState::Restarting;
            self.exit_code = None;
            self.exit_issue = None;
        }
    }

    pub(crate) fn failure(&self) -> Option<String> {
        if !matches!(self.status, ServiceState::Exited) {
            return None;
        }
        ServiceExit {
            code: self.exit_code,
            issue: self.exit_issue,
        }
        .failure(&self.name)
    }
}

fn service_name<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let name = String::deserialize(d)?;
    if crate::project::config::dns_label(&name).is_err() {
        return Err(serde::de::Error::custom("invalid service name"));
    }
    Ok(name)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ServiceState {
    Pending,
    Restarting,
    Stopping,
    Running,
    Completed,
    Exited,
    Skipped,
}

impl Supervisor {
    pub(crate) fn process_list(&self, allow_restart: bool) -> ProcessList {
        let services = self
            .nodes
            .iter()
            .zip(&self.slots)
            .map(|(node, slot)| {
                let exit = slot.service_exit(node);
                let exit_issue = exit.and_then(|e| e.issue);
                let status = match slot.state {
                    State::Pending => ServiceState::Pending,
                    State::Backoff(_) => ServiceState::Restarting,
                    State::Running(_) if slot.terminated.is_some() => ServiceState::Stopping,
                    State::Running(_) => ServiceState::Running,
                    State::Exited(Some(0)) if exit_issue.is_none() => ServiceState::Completed,
                    State::Exited(_) => ServiceState::Exited,
                    State::Skipped => ServiceState::Skipped,
                };
                let pid = match slot.state {
                    State::Running(_) => slot
                        .identity
                        .as_ref()
                        .and_then(|identity| NonZeroU32::new(identity.pid)),
                    _ => None,
                };
                Service {
                    name: node.name.clone(),
                    status,
                    pid,
                    exit_code: exit.and_then(|e| e.code),
                    exit_issue,
                    restartable: allow_restart && self.restart_index(&node.name).is_ok(),
                }
            })
            .collect();
        ProcessList { services }
    }

    #[cfg(test)]
    pub fn list(&self) -> serde_json::Value {
        serde_json::json!(self.process_list(true))
    }
}

#[test]
fn only_bounded_supervisor_service_rows_can_reach_status() {
    use serde_json::{Value, json};

    let processes = json!({"services": [
        {"name":"web","status":"running","pid":42,"restartable":true},
        {"name":"worker","status":"pending","pid":null,"restartable":false}
    ]});
    let read = serde_json::from_value::<Option<ProcessList>>;
    assert!(read(Value::Null).is_ok());
    assert_eq!(
        serde_json::to_value(read(processes.clone()).unwrap()).unwrap(),
        processes
    );
    for (key, value) in [
        ("name", json!("s".repeat(270 * 1024))),
        ("name", json!("bad name")),
        ("status", json!("unknown")),
        ("status", json!("s".repeat(270 * 1024))),
        ("pid", json!(0)),
        ("pid", json!(u64::MAX)),
        ("exit_code", json!("PRIVATE_FIELD")),
        ("exit_issue", json!("PRIVATE_FIELD")),
        ("restartable", json!({})),
        ("extra", json!("PRIVATE_FIELD")),
    ] {
        let mut invalid = processes.clone();
        invalid["services"][0][key] = value;
        assert!(read(invalid).is_err());
    }
    assert!(read(json!({"services":[null]})).is_err());
    assert!(read(json!({"services":"not a list"})).is_err());
}
