//! Show the commands and probes from the same document that confirmation
//! rechecks. Only variable names leave the agent. Private overrides are
//! reviewed separately when the agent issues a one-use approval.
use crate::machine::{
    account::{
        catalog::{self, Item},
        operation::Started,
    },
    checkout::plan::commands,
    data,
    policy::{Account, digest},
};
use anyhow::Result;
use serde_json::{Value, json};

pub(super) fn review(account: &Account, item: &Item) -> Result<Value> {
    let checkout = &item.checkout;
    let (document, manifest) = checkout.confirmed(None)?;
    let mut plan = commands(&manifest);
    let digest = digest(document.as_bytes());
    plan["started"] = json!(Started::matches(
        &catalog::runtime(account, checkout.id),
        &digest
    )?);
    plan["digest"] = json!(digest);
    plan["workspace"] = json!(checkout.id);
    plan["revision"] = json!(item.revision);
    plan["source"] = json!(checkout.source);
    plan["project"] = json!(checkout.project_id);
    plan["data"] = json!(data::preview(account, &checkout.resource(), &manifest)?);
    Ok(plan)
}
