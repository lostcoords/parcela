//! Ordinary retirement only changes the registration and its reserved names.
//! Only a distinct, one-use approval can remove a clean linked worktree.
//! Recovery always finishes registration cleanup without deleting files.
use super::{Agent, confirmation::Stamp, policy};
use crate::{
    machine::{
        account::catalog::{self, Catalog, Checkout, Item, Launch},
        checkout::WorktreeRemoval,
        data,
        edge::{
            protocol::{Action, Applied},
            store::Retirement,
        },
        policy::Account,
    },
    project::config::Manifest,
    state::private,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{io::ErrorKind, sync::Arc};
use tokio::{sync::Semaphore, task::spawn_blocking};
use uuid::Uuid;

static DELETIONS: Semaphore = Semaphore::const_new(1);

fn review_folder(account: &Account, item: &Item, db: &Catalog) -> Result<WorktreeRemoval> {
    item.require_live_registration()?;
    ensure!(
        item.lease.is_none(),
        "Stop the checkout before removing it."
    );
    // A clean branch switch can put a different project in the same folder.
    // Never forward a manifest parser error containing private project data.
    item.checkout.confirmed(None).map_err(|_| {
        anyhow::anyhow!(
            "Check parcela.yaml and the registered project ID before deleting this folder."
        )
    })?;
    let plan = WorktreeRemoval::review(&item.checkout)?;
    let root = &plan.root;
    ensure!(
        !account.home()?.starts_with(root)
            && !account.state().starts_with(root)
            && !account.runtime().starts_with(root),
        "This folder contains personal or Parcela files. Keep the folder."
    );
    db.require_separate_checkout(&item.checkout, root)?;
    Ok(plan)
}

impl Agent {
    pub(super) async fn review_deletion(&self, item: Item) -> Result<WorktreeRemoval> {
        let permit = DELETIONS.try_acquire().context("worktree_busy")?;
        let account = self.account.clone();
        spawn_blocking(move || {
            let _permit = permit;
            let db = Catalog::open(&account, false)?;
            let plan = review_folder(&account, &item, &db)?;
            ensure!(db.get(item.checkout.id)? == item, "workspace_changed");
            Ok(plan)
        })
        .await?
    }

    // Keep the stopped-workspace locks in the blocking task even if a browser
    // disconnects. Recheck before consuming authority so edits cancel both actions.
    pub(super) async fn delete_worktree(
        self: &Arc<Self>,
        guards: (private::Lock, private::Lock),
        stamp: Stamp,
        item: Item,
        approved: WorktreeRemoval,
    ) -> Result<(private::Lock, private::Lock)> {
        let permit = DELETIONS.try_acquire().context("worktree_busy")?;
        let agent = self.clone();
        spawn_blocking(move || {
            let _permit = permit;
            let db = Catalog::open(&agent.account, false)?;
            let _paths = db.exclude_path_changes()?;
            ensure!(review_folder(&agent.account, &item, &db)? == approved,
                "The worktree changed. Review the folder again.");
            agent.enrolled()?;
            tokio::runtime::Handle::current().block_on(stamp.begin(&agent, &item))?;
            // From here, the registration is durably closing. A crash cannot
            // authorize replay against a new folder at the same path.
            approved.remove(&item.checkout).context(
                "Removal started. Check the folder on the host, then finish removing the registration. Finishing never deletes files."
            )?;
            Ok(guards)
        }).await?
    }

    pub(super) async fn retirement_names(&self, id: Uuid) -> Result<Retirement> {
        let unavailable = "Reserved local URLs are unavailable. Refresh the review before retiring this checkout.";
        let Applied::Retirement(names) = self
            .link
            .request(Action::Retirement(id))
            .await
            .context(unavailable)?
        else {
            anyhow::bail!("{unavailable}")
        };
        Ok(names)
    }

    // Recheck before issuing an approval and before recording durable intent.
    // The edge compares its own digest again under the registry write lock.
    pub(super) async fn reviewed_retirement(&self, item: &Item, expected: &str) -> Result<String> {
        ensure!(item.lease.is_none(), "stop the workspace first");
        let names = self.retirement_names(item.checkout.id).await?;
        ensure!(
            digest(item, &names)? == expected,
            "The registration or reserved names changed. Refresh the review."
        );
        Ok(names.digest)
    }
}

fn digest(item: &Item, names: &Retirement) -> Result<String> {
    Ok(policy::digest(&serde_json::to_vec(&(
        &item.checkout,
        item.revision,
        names,
    ))?))
}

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

pub(super) fn review(account: &Account, item: &Item, names: Retirement) -> Result<Value> {
    ensure!(item.lease.is_none(), "stop the workspace first");
    let checkout = &item.checkout;
    let teardown = last_launch(account, item)
        .ok()
        .flatten()
        .and_then(|l| Manifest::parse_native(&l.document).ok())
        .filter(|m| m.project.id == checkout.project_id)
        .map(|m| m.hooks.teardown.is_some());
    let inventory = data::retirement(account, &checkout.resource());
    Ok(json!({
        "workspace":checkout.id, "digest":digest(item, &names)?,
        "source":checkout.source, "project":checkout.project_id, "revision":item.revision,
        "source_state":source_state(checkout), "vcs":checkout.vcs,
        "service_definitions":names.service_definitions, "local_urls":names.local_urls,
        "names_retired":names.retired, "last_teardown":teardown,
        "inventory_available":inventory.is_ok(), "resource":inventory.ok().flatten(),
    }))
}

#[test]
fn deletion_requires_the_registered_project_and_redacts_parse_errors() -> Result<()> {
    use std::fs;

    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let source = root.join("source");
    private::directory(&source.join(".git"))?;
    let manifest = source.join("parcela.yaml");
    let document = "version: 1\nproject: shop\nservices: {web: {command: private-command}}";
    fs::write(&manifest, document)?;
    let mut account = policy::tests::fixture().accounts.remove(0);
    account.fixture_state = Some(root.join("state"));
    let mut db = Catalog::fixture(&account.state())?;
    let item = db.register(&source, None)?;
    for replacement in [
        Some(document.replace("shop", "other")),
        Some("private-invalid: [".to_owned()),
        None,
    ] {
        match replacement {
            Some(text) => fs::write(&manifest, text)?,
            None => fs::remove_file(&manifest)?,
        }
        assert_eq!(item.checkout.state(), "verified");
        let error = review_folder(&account, &item, &db).unwrap_err();
        assert!(error.to_string().contains("registered project ID"));
        assert!(!format!("{error:?}").contains("private-"));
    }
    Ok(())
}

#[test]
fn retirement_needs_neither_live_source_nor_private_inputs() -> Result<()> {
    use std::{fs, os::unix::fs::symlink};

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
    let names = Retirement {
        local_urls: vec!["https://previous-test.localhost:1443".into()],
        service_definitions: vec!["svc:app-abcdefghij".into()],
        retired: false,
        digest: "private-edge-digest".into(),
    };
    let plan = || review(&account, &item, names.clone());
    let initial = plan()?;
    assert_eq!(initial["local_urls"], json!(names.local_urls));
    assert_eq!(
        initial["service_definitions"],
        json!(names.service_definitions)
    );
    assert_eq!(initial["names_retired"], false);
    assert!(initial["last_teardown"].is_null());
    let mut changed = names.clone();
    changed
        .local_urls
        .push("https://new-test.localhost:1443".into());
    assert_ne!(initial["digest"], digest(&item, &changed)?);
    changed = names.clone();
    changed.retired = true;
    assert_ne!(initial["digest"], digest(&item, &changed)?);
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
    assert_eq!(recorded["local_urls"], initial["local_urls"]);
    assert!(!recorded.to_string().contains("shop-test.localhost"));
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
    let mut unsupported = last_launch(&account, &item)?.unwrap();
    unsupported.document.push_str("tasks: {}\n");
    private::write_json(&runtime.join("run.json"), &unsupported)?;
    assert!(plan()?["last_teardown"].is_null());
    item.lease = Some(Uuid::new_v4());
    assert!(review(&account, &item, names).is_err());
    Ok(())
}
