//! Owner-only management of existing dashboard credentials. Only the owner
//! terminal may invite or approve a device. Browser requests never contain
//! a browser key, a credential digest, an enrollment ID or a peer supplied as
//! authority for a write.
use super::{Access, Agent, browser::Session, policy};
use anyhow::{Context, Result, bail, ensure};
use parcela_browser::Status;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use tokio::task::spawn_blocking;
use uuid::Uuid;

const MAX_AGE: u64 = 120_000;
const CHANGED: &str = "Device approval changed. Refresh and review again.";
const UNAVAILABLE: &str =
    "Device management is unavailable. Check the private dashboard connection.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    device: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirm {
    approval: Uuid,
}

enum Action {
    Review(Prepare),
    Revoke(Confirm),
}

impl Action {
    fn parse(path: &str, bytes: &[u8]) -> Result<Self> {
        let parsed = match path {
            "/api/devices/prepare" => serde_json::from_slice(bytes).map(Self::Review),
            "/api/devices/revoke" => serde_json::from_slice(bytes).map(Self::Revoke),
            _ => bail!("unknown_action"),
        };
        parsed.map_err(|_| anyhow::anyhow!("invalid_device_action"))
    }
}

// A view ID only selects the exact observed record. A new access channel,
// credential replacement or suspension invalidates an open browser dialog.
fn selector(epoch: Uuid, record: &Status) -> Result<String> {
    Ok(policy::digest(&serde_json::to_vec(&(epoch, record))?))
}

fn row(epoch: Uuid, record: &Status) -> Result<Value> {
    Ok(json!({
        "id":selector(epoch,record)?,
        "node":record.binding.node(),
        // Tailscale user IDs may exceed JavaScript's safe integer range.
        "user":record.binding.user().to_string(),
        "active":record.active
    }))
}

fn selected<'a>(epoch: Uuid, inventory: &'a [Status], id: &str) -> Result<&'a Status> {
    for record in inventory {
        if selector(epoch, record)? == id {
            return Ok(record);
        }
    }
    bail!(CHANGED)
}

struct Review {
    session: String,
    issued: u64,
    device: String,
}

#[derive(Default)]
pub(super) struct Reviews(HashMap<Uuid, Review>);

impl Reviews {
    fn prune(&mut self, now: u64) {
        self.0
            .retain(|_, r| now >= r.issued && now - r.issued < MAX_AGE);
    }

    fn offer(&mut self, session: &str, now: u64, device: String) -> Result<Uuid> {
        self.prune(now);
        // A new review in the same browser supersedes an abandoned dialog.
        self.0.retain(|_, r| r.session != session);
        ensure!(
            self.0.len() < 64,
            "Too many pending device confirmations. Try again in two minutes."
        );
        let id = Uuid::new_v4();
        self.0.insert(
            id,
            Review {
                session: session.into(),
                issued: now,
                device,
            },
        );
        Ok(id)
    }

    fn consume(&mut self, session: &str, now: u64, approval: Uuid) -> Result<String> {
        self.prune(now);
        ensure!(
            self.0.get(&approval).is_some_and(|r| r.session == session),
            "Confirmation expired or already used. Review the device again."
        );
        Ok(self.0.remove(&approval).expect("checked").device)
    }
}

impl Agent {
    fn device_channel(&self, policy: &policy::Tailnet) -> Option<Arc<Access>> {
        let access = self.remote.read().ok()?.upgrade()?;
        (access.edge.live()
            && access.scope.installation() == self.installation
            && access.scope.enrollment() == self.account.id
            && access.scope.tailnet() == policy.device.tailnet
            && access.scope.fqdn() == policy.device.fqdn)
            .then_some(access)
    }

    /// Project only this authenticated owner's inventory. A busy or
    /// disconnected store is distinct from a confirmed empty inventory.
    pub(in crate::machine::account::dashboard) fn device_view(
        &self,
        health: &mut Value,
    ) -> Result<()> {
        if !health["remote_dashboard"].is_object() {
            return Ok(());
        }
        let (machine, _) = self.enrolled()?;
        let Some(policy) = machine.tailnet.as_ref().filter(|t| {
            machine.revision == health["revision"].as_u64().unwrap_or_default()
                && t.dashboard.contains(&self.account.id)
        }) else {
            health["remote_dashboard"] = Value::Null;
            health["capabilities"]["remote_dashboard"] = json!(false);
            return Ok(());
        };
        let devices = if let Some(access) = self.device_channel(policy)
            && let Ok(state) = access.credentials.try_lock()
        {
            let mut inventory = state.account.inventory();
            inventory.sort_by(|a, b| a.binding.node().cmp(b.binding.node()));
            Some(
                inventory
                    .iter()
                    .map(|entry| row(access.epoch, entry))
                    .collect::<Result<Vec<_>>>()?,
            )
        } else {
            None
        };
        health["remote_dashboard"]["hostname"] = json!(policy.device.fqdn);
        health["remote_dashboard"]["devices"] = json!(devices);
        Ok(())
    }

    pub(in crate::machine::account::dashboard) async fn device_action(
        self: &Arc<Self>,
        path: &str,
        bytes: &[u8],
        session: Session,
    ) -> Result<Value> {
        let action = Action::parse(path, bytes)?;
        session.recheck().await?;
        let owner = self.clone();
        spawn_blocking(move || {
            let (machine, _) = owner.enrolled()?;
            let policy = machine
                .tailnet
                .as_ref()
                .filter(|t| t.dashboard.contains(&owner.account.id))
                .context(UNAVAILABLE)?;
            let access = owner.device_channel(policy).context(UNAVAILABLE)?;
            // A blocking worker may have waited since recheck(). Refresh
            // the visitor on the actual connection before taking any lock.
            if let Session::Private(_, remote) = &session {
                access.current(&remote.visitor).context("peer_changed")?;
            }
            let mut state = access
                .credentials
                .try_lock()
                .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
            // Validate the live profile approval first, then take the browser lock.
            // Keep the credential writer through the exact-binding commit.
            let current = if let Session::Private(id, remote) = &session {
                remote.check_locked(&access, &mut state, id)?;
                Some(remote.binding.as_ref())
            } else {
                None
            };
            let now = owner.browser.check_id(session.id())?;
            let inventory = state.account.inventory();
            match action {
                Action::Review(Prepare { device }) => {
                    let target = selected(access.epoch, &inventory, &device)?;
                    let approval = state.reviews.offer(session.id(), now, device)?;
                    Ok(
                        json!({"approval":approval,"device":row(access.epoch,target)?,
                        "current":current==Some(&target.binding)}),
                    )
                }
                Action::Revoke(Confirm { approval }) => {
                    let device = state.reviews.consume(session.id(), now, approval)?;
                    let target = selected(access.epoch, &inventory, &device)?;
                    ensure!(
                        access.revoke_locked(&mut state, &target.binding, super::Suspension::Owner)?,
                        "Device suspended locally. Reconnect and retry revocation to remove the credential."
                    );
                    Ok(json!({"revoked":true}))
                }
            }
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parcela_browser::{Binding, Scope};

    fn record(scope: &Scope, credential: u8, active: bool) -> Status {
        Status {
            binding: Binding::new(scope.clone(), "desktop", u64::MAX, [credential; 32]).unwrap(),
            active,
            replacing: None,
        }
    }

    fn scope() -> Scope {
        Scope::new(
            Uuid::new_v4(),
            Uuid::new_v4(),
            "fixture",
            "tower.fixture.ts.net",
        )
        .unwrap()
    }

    #[test]
    fn view_only_projects_owner_visible_identity_and_approval() -> Result<()> {
        let identity = scope();
        let epoch = Uuid::new_v4();
        let target = record(&identity, 5, true);
        let view = row(epoch, &target)?;
        let id = selector(epoch, &target)?;
        assert_eq!(
            view,
            json!({"id":id,"node":"desktop","user":u64::MAX.to_string(),"active":true})
        );
        assert_eq!(id.len(), 64);
        let rendered = view.to_string();
        assert!(!rendered.contains(&identity.enrollment().to_string()));
        assert!(!rendered.contains(&identity.installation().to_string()));
        assert!(!rendered.contains("digest"));
        assert_ne!(id, policy::digest(&target.binding.digest()));
        assert_eq!(row(epoch, &record(&identity, 5, false))?["active"], false);
        Ok(())
    }

    #[test]
    fn stale_review_cannot_revoke_a_replacement_or_another_account() -> Result<()> {
        let identity = scope();
        let epoch = Uuid::new_v4();
        let target = record(&identity, 5, true);
        let mut reviews = Reviews::default();
        let approval = reviews.offer("owner", 100, selector(epoch, &target)?)?;
        assert!(reviews.consume("other", 101, approval).is_err());
        let id = reviews.consume("owner", 102, approval)?;
        assert!(reviews.consume("owner", 102, approval).is_err());
        let current = std::slice::from_ref(&target);
        assert!(selected(epoch, current, &id)?.binding == target.binding);
        assert!(selected(epoch, current, "desktop").is_err());
        assert!(selected(Uuid::new_v4(), current, &id).is_err());
        assert!(selected(epoch, &[], &id).is_err());
        for changed in [
            record(&identity, 6, true),
            record(&identity, 5, false),
            record(&scope(), 5, true),
        ] {
            assert!(selected(epoch, &[changed], &id).is_err());
        }
        Ok(())
    }

    #[test]
    fn abandoned_expired_and_clock_reversed_confirmations_are_closed() -> Result<()> {
        let mut reviews = Reviews::default();
        let old = reviews.offer("owner", 100, "first".into())?;
        let current = reviews.offer("owner", 101, "second".into())?;
        assert!(reviews.consume("owner", 102, old).is_err());
        assert!(reviews.consume("owner", 101 + MAX_AGE, current).is_err());
        let rollback = reviews.offer("owner", 100, "new".into())?;
        assert!(reviews.consume("owner", 99, rollback).is_err());
        for n in 0..64 {
            reviews.offer(&n.to_string(), 120, "test".into())?;
        }
        assert!(reviews.offer("overflow", 120, "test".into()).is_err());
        reviews.offer("owner", 120 + MAX_AGE, "new".into())?;
        Ok(())
    }

    #[test]
    fn no_browser_action_can_issue_or_approve_a_pairing_or_target_a_node() {
        for path in [
            "pair",
            "register",
            "invite",
            "confirm",
            "approve",
            "login",
            "revoke/desktop",
        ] {
            assert!(Action::parse(&format!("/api/devices/{path}"), br#"{}"#).is_err());
        }
        for body in [
            json!({"node":"desktop"}),
            json!({"approval":Uuid::new_v4(),"node":"desktop"}),
            json!({"device":"desktop"}),
            json!({"approval":"desktop"}),
        ] {
            assert!(Action::parse("/api/devices/revoke", body.to_string().as_bytes()).is_err());
        }
        assert!(
            Action::parse("/api/devices/prepare", br#"{"device":"x","approve":true}"#).is_err()
        );
    }
}
