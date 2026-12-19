//! Only the enrolled owner's protected CLI socket reaches this path.
//! A private transport outage does not grant any browser a local identity.
use super::*;

const UNAVAILABLE: &str =
    "control_store_unavailable: check the account service and retry parcela ui --devices";

fn report(store: &Store, connected: bool) -> Value {
    let mut inventory = store.inventory();
    inventory.sort_by(|a, b| a.binding.node().cmp(b.binding.node()));
    let devices = inventory
        .iter()
        .map(|s| {
            json!({
                "node":s.binding.node(), "user":s.binding.user(), "active":s.active
            })
        })
        .collect::<Vec<_>>();
    json!({
        "dashboard":format!("https://{}/",store.scope().fqdn()),
        "connected":connected,
        "devices":devices,
        "history":store.history()
    })
}

fn named(store: &Store, node: &str) -> Result<Binding> {
    // The checked snapshot enforces one record per node. Select under the
    // writer lease and keep it through suspension and exact edge detach.
    store
        .inventory()
        .into_iter()
        .find(|s| s.binding.node() == node)
        .map(|s| s.binding)
        .context("no_matching_control_device")
}

fn pending(binding: &Binding) -> Value {
    let node = binding.node();
    json!({
        "suspended":node,
        "pending":true,
        "next":format!("When the control channel reconnects, run parcela ui --revoke {node} to finish removal.")
    })
}

fn manage(
    path: &Path,
    scope: Scope,
    access: Option<&Access>,
    node: Option<&str>,
    assigned: impl FnOnce() -> Result<()>,
) -> Result<Value> {
    if let Some(access) = access {
        ensure!(access.scope == scope, "wrong_dashboard_assignment");
        let mut state = access.credentials()?;
        assigned()?;
        let store = state.account.checked_store().context(UNAVAILABLE)?;
        let Some(node) = node else {
            return Ok(report(store, access.edge.live()));
        };
        let binding = named(store, node)?;
        if access
            .revoke_locked(&mut state, &binding, Suspension::Owner)
            .context(UNAVAILABLE)?
        {
            return Ok(json!({"revoked":node}));
        }
        return Ok(pending(&binding));
    }
    // No active verifier. Do not invent dispatch evidence, initialize a
    // missing store or try another writer when a concurrent handshake
    // holds the lock. A successful local write will close the peer at the
    // next authenticated reconciliation before any sign-in is accepted.
    let mut store = Store::open(path, scope).context(UNAVAILABLE)?;
    assigned()?;
    let Some(node) = node else {
        return Ok(report(&store, false));
    };
    let binding = named(&store, node)?;
    store.suspend(&binding).context(UNAVAILABLE)?;
    Ok(pending(&binding))
}

impl Agent {
    pub(in crate::machine::account) async fn devices(&self, node: Option<String>) -> Result<Value> {
        let (machine, _) = self.enrolled()?;
        let policy = machine
            .tailnet
            .as_ref()
            .filter(|p| self.account.headless && p.dashboard.contains(&self.account.id))
            .context("private_dashboard_disabled")?;
        let scope = Scope::new(
            self.installation,
            self.account.id,
            &policy.device.tailnet,
            &policy.device.fqdn,
        )?;
        let path = self.account.state();
        let access = self.remote.read().expect("remote dashboard").upgrade();
        spawn_blocking(move || {
            manage(&path, scope, access.as_deref(), node.as_deref(), || {
                // A command may have queued behind a credential commit.
                // Never use the previous policy after a reassignment.
                ensure!(
                    policy::Machine::load()? == machine,
                    "machine_policy_changed"
                );
                Ok(())
            })
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn offline_management_needs_the_existing_store_exclusive_lease_and_current_assignment()
    -> Result<()> {
        let root = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let path = root.path().canonicalize()?;
        let scope = Scope::new(
            Uuid::new_v4(),
            Uuid::new_v4(),
            "fixture",
            "tower.fixture.ts.net",
        )?;
        let read = || manage(&path, scope.clone(), None, None, || Ok(()));
        assert!(read().is_err());
        assert!(!path.join("passkeys").exists());
        let store = Store::initialize(&path, scope.clone())?;
        assert!(read().is_err());
        drop(store);
        let file = path.join("passkeys/credentials");
        let original = fs::read(&file)?;
        assert_eq!(
            read()?,
            json!({
                "dashboard":"https://tower.fixture.ts.net/",
                "connected":false,"devices":[],"history":[]
            })
        );
        let other = Scope::new(
            scope.installation(),
            Uuid::new_v4(),
            scope.tailnet(),
            scope.fqdn(),
        )?;
        assert!(manage(&path, other, None, None, || Ok(())).is_err());
        let changed = manage(&path, scope.clone(), None, None, || {
            bail!("assignment_changed")
        });
        assert_eq!(changed.unwrap_err().to_string(), "assignment_changed");
        assert!(manage(&path, scope.clone(), None, Some("desktop"), || Ok(())).is_err());
        let binding = Binding::new(scope.clone(), "desktop", 19, [42; 32])?;
        let pending = pending(&binding);
        assert_eq!(pending["suspended"], "desktop");
        assert!(pending["pending"] == true && pending["revoked"].is_null());
        assert!(
            pending["next"]
                .as_str()
                .unwrap()
                .contains("parcela ui --revoke desktop")
        );
        let marker = path.join("passkeys/pending-write");
        fs::write(&marker, b"interrupted")?;
        assert!(read().is_err());
        assert_eq!(fs::read(&marker)?, b"interrupted");
        assert_eq!(fs::read(file)?, original);
        Ok(())
    }
}
