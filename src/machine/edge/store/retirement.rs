//! Review the same complete set of claims we retire. A stopped workspace
//! can have reservations from any earlier run, including a failed launch.
use super::{Machine, Name, Store, check_installation, connect, removed, suffix, valid_assignment};
use crate::machine::policy::{MAX_NAMES, digest};
use anyhow::{Result, ensure};
use rusqlite::{OpenFlags, Transaction, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retirement {
    pub local_urls: Vec<String>,
    pub service_definitions: Vec<String>,
    pub retired: bool,
    pub digest: String,
}

impl Store {
    pub(in crate::machine::edge) fn retirement(
        &self,
        policy: &Machine,
        account: Uuid,
        workspace: Uuid,
    ) -> Result<Retirement> {
        let mut conn = connect(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let tx = conn.transaction()?;
        check_installation(&tx, self.installation)?;
        let (review, _) = snapshot(&tx, policy, account, workspace)?;
        Ok(review)
    }

    pub(in crate::machine::edge) fn retire(
        &self,
        policy: &Machine,
        account: Uuid,
        workspace: Uuid,
        expected: &str,
    ) -> Result<(Retirement, Vec<Uuid>)> {
        self.change(|tx| {
            let (mut review, bindings) = snapshot(tx, policy, account, workspace)?;
            ensure!(review.digest == expected, "reservations_changed");
            if !review.retired {
                let scope = params![account.to_string(), workspace.to_string()];
                let active: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM runs WHERE account=?1 AND workspace=?2 AND plan IS NOT NULL)",
                    scope, |r| r.get(0))?;
                ensure!(!active, "workspace_busy");
                tx.execute("INSERT INTO removed VALUES (?1,?2)", scope)?;
                tx.execute("UPDATE names SET retired=1 WHERE account=?1 AND workspace=?2", scope)?;
                review.retired = true;
            }
            Ok((review, bindings))
        })
    }
}

fn snapshot(
    tx: &Transaction<'_>,
    policy: &Machine,
    account: Uuid,
    workspace: Uuid,
) -> Result<(Retirement, Vec<Uuid>)> {
    ensure!(!workspace.is_nil(), "dashboard_reserved");
    let revision: i64 = tx.query_row(
        "SELECT revision FROM machine WHERE id=?1",
        [policy.id.to_string()],
        |row| row.get(0),
    )?;
    ensure!(
        revision == i64::try_from(policy.revision)?,
        "policy_changed"
    );
    let owner = account.to_string();
    let id = workspace.to_string();
    let retired = removed(tx, &owner, &id)?;
    // Preserve historical assignments after a lost reply or a switch to
    // wildcard DNS. Only an explicit assignment identifies a real Service.
    let mut query = tx.prepare(
        "SELECT n.binding,n.hostname,n.retired,s.binding IS NOT NULL
         FROM names n LEFT JOIN service_assignments s USING(binding)
         WHERE n.account=?1 AND n.workspace=?2 ORDER BY n.hostname LIMIT ?3",
    )?;
    let mut rows = query.query(params![owner, id, i64::try_from(MAX_NAMES + 1)?])?;
    let mut bindings = Vec::new();
    let mut local_urls = Vec::new();
    let mut service_definitions = Vec::new();
    while let Some(row) = rows.next()? {
        let name = Name {
            binding: row.get::<_, String>(0)?.parse()?,
            hostname: row.get(1)?,
        };
        ensure!(
            bindings.len() < MAX_NAMES
                && row.get::<_, bool>(2)? == retired
                && valid_assignment(account, name.binding, &name.hostname, false),
            "invalid_reservations"
        );
        local_urls.push(name.url(policy.local.port));
        bindings.push(name.binding);
        if row.get::<_, bool>(3)? {
            service_definitions.push(format!("svc:app-{}", suffix(account, name.binding, 10)));
        }
    }
    service_definitions.sort();
    // The tombstone changes on success. The reviewed claims must still match
    // on an idempotent retry, even if the first reply was lost.
    let digest = digest(&serde_json::to_vec(&(
        account,
        workspace,
        &bindings,
        &local_urls,
        &service_definitions,
    ))?);
    Ok((
        Retirement {
            local_urls,
            service_definitions,
            retired,
            digest,
        },
        bindings,
    ))
}
