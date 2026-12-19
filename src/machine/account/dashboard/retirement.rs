//! Retirement only changes the registration and its reserved names. A
//! missing checkout, failed launch or unreadable inventory must not prevent it.
use super::confirmation::retirement_digest;
use crate::{
    machine::{
        account::catalog::{self, Checkout, Item, Launch},
        data,
        policy::Account,
    },
    project::config::Manifest,
    state::private,
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::io::ErrorKind;

// Inspect the directory entry only. Never open the manifest, VCS pointers
// or files in a possibly replaced checkout to explain a registration.
fn source_state(checkout: &Checkout) -> &'static str {
    for path in checkout
        .source
        .ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        match path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => return "missing",
            Err(_) => return "unverified",
            Ok(m) if !m.is_dir() => return "replaced",
            Ok(m) if path == checkout.source && checkout.identity.starts_with("born:") => {
                return if private::stable_identity(&m) == checkout.identity {
                    "verified"
                } else {
                    "replaced"
                };
            }
            Ok(_) => (),
        }
    }
    "unverified"
}

fn last_launch(account: &Account, item: &Item) -> Result<Option<Launch>> {
    private::existing_directory(&account.state().join("workspaces"))?;
    private::existing_directory(&catalog::runtime(account, item.checkout.id))?;
    Launch::read(account, item)
}

pub(super) fn review(account: &Account, item: &Item, services: Vec<String>) -> Result<Value> {
    ensure!(item.lease.is_none(), "stop the workspace first");
    let checkout = &item.checkout;
    let launch = last_launch(account, item).ok().flatten();
    let urls = launch.as_ref().map(|l| {
        l.services()
            .into_iter()
            .map(|e| json!({"service":e.service, "url":e.public_url}))
            .collect::<Vec<_>>()
    });
    let teardown = launch
        .as_ref()
        .and_then(|l| Manifest::parse(&l.document).ok())
        .filter(|m| m.project.id == checkout.project_id)
        .map(|m| m.hooks.teardown.is_some());
    let inventory = data::retirement(account, &checkout.resource());
    Ok(json!({
        "workspace":checkout.id, "digest":retirement_digest(checkout)?,
        "source":checkout.source, "project":checkout.project_id, "revision":item.revision,
        "source_state":source_state(checkout), "vcs":checkout.vcs,
        "service_definitions":services, "last_urls":urls, "last_teardown":teardown,
        "inventory_available":inventory.is_ok(), "resource":inventory.ok().flatten(),
    }))
}

#[test]
fn retirement_needs_neither_live_source_nor_private_inputs() -> Result<()> {
    use crate::machine::policy;
    use std::{fs, os::unix::fs::symlink};
    use uuid::Uuid;

    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = root.join("source");
    private::directory(&source.join(".git"))?;
    let document = "version: 1\nproject: shop\nservices:\n  web: {command: 'private-command'}\nhooks:\n  teardown: {command: 'private-hook'}\n";
    fs::write(source.join("parcela.yaml"), document)?;
    let mut account = policy::tests::fixture().accounts.remove(0);
    account.fixture_state = Some(root.join("state"));
    account.uid = u32::MAX; // No enrollment proof or inventory in this fixture.
    let mut item = catalog::Catalog::fixture(&account.state())?.register(&source, None)?;
    let id = item.checkout.id;
    let runtime = catalog::runtime(&account, id);
    private::directory(&runtime)?;
    let plan = || review(&account, &item, Vec::new());
    assert!(plan()?["last_urls"].is_null());
    private::write_json(
        &runtime.join("run.json"),
        &json!({
            "checkout":item.checkout, "document":document, "inputs":"private-input-fingerprint",
            "local_port":32443, "boot":"test", "allocation":{
                "workspace":id, "generation":1, "run":Uuid::new_v4(), "ports":{},
                "endpoints":{"web":[{"binding":Uuid::new_v4(), "hostname":"shop-test.localhost"},32444]}
            }
        }),
    )?;
    fs::write(source.join("parcela.yaml"), "invalid")?;
    let recorded = plan()?;
    assert_eq!(recorded["vcs"], "git");
    assert_eq!(recorded["source_state"], "verified");
    assert_eq!(recorded["inventory_available"], false);
    assert_eq!(recorded["last_teardown"], true);
    assert_eq!(
        recorded["last_urls"][0]["url"],
        "https://shop-test.localhost:32443"
    );
    assert!(!recorded.to_string().contains("private-"));
    let moved = root.join("moved");
    fs::rename(&source, &moved)?;
    assert_eq!(plan()?["source_state"], "missing");
    symlink(&moved, &source)?;
    assert_eq!(plan()?["source_state"], "replaced");
    fs::remove_file(&source)?;
    private::directory(&source)?;
    fs::write(source.join("parcela.yaml"), "private-replacement")?;
    let mut expected = recorded;
    expected["source_state"] = json!("replaced");
    assert_eq!(plan()?, expected);
    item.lease = Some(Uuid::new_v4());
    assert!(review(&account, &item, Vec::new()).is_err());
    Ok(())
}
