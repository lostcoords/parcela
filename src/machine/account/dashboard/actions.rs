//! Fixed, owner-only operations on an existing registration. A browser
//! cannot supply a path, shell command, environment, port or target URL.
use super::{Agent, ipc, policy};
use crate::{
    ingress::issuer::Anchor,
    machine::{
        account::{
            Target,
            catalog::{self, Catalog},
            operation,
        },
        data,
        edge::protocol::{Action, Applied},
        trust,
    },
    state::private,
};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use uuid::Uuid;

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Theme {
    #[default]
    Auto,
    Dark,
    Light,
}
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    theme: Theme,
    compact: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    digest: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Restart {
    run: Uuid,
    service: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Live {
    run: Uuid,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transfer {
    digest: String,
    name: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fresh {
    digest: String,
    retained: Vec<Uuid>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Setup {
    digest: String,
    generation: i64,
    decision: data::Resolution,
}

fn workspace(path: &str) -> Result<(Uuid, &str)> {
    let Some((id, action)) = path
        .strip_prefix("/api/workspaces/")
        .and_then(|s| s.split_once('/'))
    else {
        bail!("unknown_action")
    };
    let uuid = Uuid::parse_str(id)?;
    ensure!(uuid.to_string() == id, "invalid_workspace");
    Ok((uuid, action))
}

impl Agent {
    fn state(&self, csrf: &str) -> Result<Value> {
        let account = &self.account;
        let preferences =
            catalog::optional::<Preferences>(&account.state().join("preferences.json"))?
                .unwrap_or_default();
        let ca = Anchor::read(Path::new(policy::ANCHOR), 0)?;
        let fingerprint = ca.fingerprint();
        let trusted = trust::trusted(&fingerprint).ok();
        let ack = self.routes.read().expect("routes").last_ack;
        Ok(json!({
            "csrf":csrf,"account":{"alias":account.alias,"login":account.login,"uid":account.uid},
            "health":{
                "version":concat!(env!("CARGO_PKG_VERSION"),"-native.1"),"agent_pid":std::process::id(),
                "port":self.port,"trust_fingerprint":fingerprint,"expires_at":ca.expires_at(),"trusted":trusted,
                "edge":if ack.is_some_and(ipc::fresh){"connected"}else{"unavailable"},
                "last_renewal_ms":ack,"observed_ms":ipc::stamp()?,"max_runs":account.max_runs,
                "max_names":account.max_names,"streams":account.streams
            },
            "workspaces":self.list()?,"preferences":preferences,
            "capabilities":{"lan":false,"tailnet":false,"remote":false,"reviews":false}
        }))
    }

    pub(super) fn read(&self, path: &str, csrf: &str) -> Result<Value> {
        if path == "/api/state" {
            return self.state(csrf);
        }
        let (id, action) = workspace(path)?;
        let item = Catalog::open(&self.account, false)?.get(id)?;
        match action {
            "logs" => operation::tail(&self.account, id, None, 200),
            "plan" => {
                let (document, manifest) = item.checkout.confirmed(None)?;
                let services:Vec<_>=manifest.processes.iter().map(|(name,p)|json!({
                    "name":name,"command":p.command,"working_dir":p.working_dir,"stop":p.stop,
                    "depends_on":p.depends_on,"healthcheck":p.healthcheck
                })).collect();
                let hooks: Vec<_> = manifest
                    .hooks
                    .iter()
                    .map(|(name, hook)| json!({"name":name,"command":hook.command}))
                    .collect();
                let preview = data::preview(&self.account, &item.checkout.resource(), &manifest)?;
                Ok(json!({
                    "workspace":id,"digest":policy::digest(document.as_bytes()),"source":item.checkout.source,
                    "project":item.checkout.project_id,"services":services,"hooks":hooks,"ports":manifest.ports,"data":preview,"declared":manifest.data,
                }))
            }
            _ => bail!("unknown_action"),
        }
    }

    pub(super) async fn act(&self, path: &str, bytes: &[u8]) -> Result<Value> {
        self.enrolled()?;
        if path == "/api/preferences" {
            let prefs: Preferences = serde_json::from_slice(bytes)?;
            private::write_json(&self.account.state().join("preferences.json"), &prefs)?;
            return Ok(json!(prefs));
        }
        let (id, action) = workspace(path)?;
        let target = Target::Id(id);
        match action {
            "up" => {
                let request: Review = serde_json::from_slice(bytes)?;
                let (_, run) = self.start(&target, Some(&request.digest)).await?;
                Ok(json!({"run":run}))
            }
            "down" => {
                let request: Live = serde_json::from_slice(bytes)?;
                self.down(&target, Some(request.run)).await
            }
            "restart" => {
                let req: Restart = serde_json::from_slice(bytes)?;
                self.restart(id, req.run, req.service).await
            }
            "retire" => {
                let request: Review = serde_json::from_slice(bytes)?;
                let _guard = operation::stopped_locks(&self.account, id)?;
                let item = Catalog::open(&self.account, false)?.get(id)?;
                item.checkout.confirmed(Some(&request.digest))?;
                ensure!(
                    matches!(self.link.request(Action::Retire(id)).await?, Applied::Done),
                    "retire_pending"
                );
                Catalog::open(&self.account, true)?.retire(id)?;
                Ok(json!({"retired":id}))
            }
            "snapshot" | "restore" | "fresh" | "setup" => {
                let account = self.account.clone();
                let action = action.to_owned();
                let bytes = bytes.to_owned();
                tokio::task::spawn_blocking(move || {
                    let _guard = operation::stopped_locks(&account, id)?;
                    let item = Catalog::open(&account, false)?.get(id)?;
                    let resource = item.checkout.resource();
                    let approved =
                        |digest: &str| item.checkout.confirmed(Some(digest)).map(|(_, m)| m);
                    match action.as_str() {
                        "snapshot" | "restore" => {
                            let req: Transfer = serde_json::from_slice(&bytes)?;
                            let manifest = approved(&req.digest)?;
                            if action == "snapshot" {
                                data::snapshot(&account, &resource, &manifest, &req.name)?;
                            } else {
                                data::restore(&account, &resource, &manifest, &req.name)?;
                            }
                        }
                        "fresh" => {
                            let req: Fresh = serde_json::from_slice(&bytes)?;
                            data::choose_fresh(
                                &account,
                                &resource,
                                &approved(&req.digest)?,
                                &req.retained,
                            )?;
                        }
                        "setup" => {
                            let req: Setup = serde_json::from_slice(&bytes)?;
                            data::resolve_setup(
                                &account,
                                &resource,
                                &approved(&req.digest)?,
                                req.generation,
                                req.decision,
                            )?;
                        }
                        _ => bail!("unknown_action"),
                    }
                    Ok(json!({"ok":true}))
                })
                .await?
            }
            _ => bail!("unknown_action"),
        }
    }
}
