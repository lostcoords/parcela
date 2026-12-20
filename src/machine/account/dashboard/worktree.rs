//! Owner-approved sibling registration. The browser supplies a short name or
//! an opaque selection from the registered repository's own inventory.
mod jj;

use super::{Agent, browser::Session, confirmation::Stamp};
use crate::{
    machine::{
        account::{
            Settings,
            catalog::{self, Catalog, Checkout, Item, Sibling},
        },
        checkout::{Repository, inspect_worktrees},
        policy::{Account, digest},
    },
    project::checkout::GitSibling,
    state::private::Lock,
};
#[cfg(test)]
use crate::{project::config::Manifest, state::private};
use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::{sync::Semaphore, task::spawn_blocking};

static WORKTREES: Semaphore = Semaphore::const_new(1);

#[derive(Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Request {
    Create(String),
    Register(String),
}

pub(super) struct Plan {
    pub view: Value,
    pub proof: String,
    action: Action,
}

enum Action {
    Git(GitSibling, String, Option<PathBuf>),
    Jj(jj::JjSibling, String, Option<PathBuf>),
    Register { sibling: Sibling, selection: String },
}

fn selected_sibling(item: &Item, items: &[Item], selection: &str) -> Result<Value> {
    let listing = inspect_worktrees(item, item.revision, items)?;
    listing["worktrees"]
        .as_array()
        .context("inventory unavailable")?
        .iter()
        .find(|row| row["state"] == "unregistered" && row["selection"].as_str() == Some(selection))
        .cloned()
        .context("Worktree changed. Refresh the list and review again.")
}

fn verified_sibling(
    source: &Checkout,
    path: &Path,
    name: Option<&str>,
    git: Option<&GitSibling>,
    home: Option<PathBuf>,
) -> Result<Sibling> {
    source.validate()?;
    let new = Sibling::prepare(path, name, git, home)?;
    let repo = Repository::locate(&source.source)?;
    let sibling = Repository::locate(path)?;
    ensure!(
        repo.root != sibling.root
            && repo.includes(&sibling)
            && source.source.strip_prefix(repo.root)? == path.strip_prefix(sibling.root)?,
        "wrong sibling"
    );
    ensure!(
        new.checkout.project_id == source.project_id,
        "project_changed"
    );
    Ok(new)
}

impl Plan {
    fn review(account: &Account, item: &Item, request: &Request) -> Result<Self> {
        let home = Settings::load(account)?.data_home;
        let storage = if home.is_some() {
            "home"
        } else {
            "installation"
        };
        let source = &item.checkout;
        item.require_live_registration()?;
        source.validate()?;
        let items = Catalog::open(account, false)?.all(false)?;
        ensure!(items.contains(item), "workspace_changed");
        let (view, action, evidence) = match request {
            Request::Create(name) => {
                crate::project::config::dns_label(name).map_err(|_| {
                    anyhow!("Use a short lowercase name with letters, numbers or internal hyphens.")
                })?;
                let paths: Vec<_> = items.into_iter().map(|i| i.checkout.source).collect();
                let relative = source
                    .source
                    .strip_prefix(Repository::locate(&source.source)?.root)?;
                let view = |directory: &Path, commit: &str| {
                    let mut path = directory.to_owned();
                    if !relative.as_os_str().is_empty() {
                        path.push(relative);
                    }
                    json!({"path":path, "root":directory,"name":name,"commit":commit,"vcs":source.vcs,
                        "data_location":storage,"create":true})
                };
                match source.vcs.as_str() {
                    "git" => {
                        let plan = GitSibling::review(&source.source, &source.project_id, name, &paths)
                            .map_err(|_| anyhow!("Choose an unused name and commit a valid parcela.yaml for this project in Git. Remove project sharing settings."))?;
                        let evidence = digest(&plan.manifest);
                        (
                            view(&plan.directory, &plan.commit),
                            Action::Git(plan, name.clone(), home),
                            evidence,
                        )
                    }
                    "jj" => {
                        let plan = jj::JjSibling::review(source, name, &paths)
                            .map_err(|_| anyhow!("Choose an unused name and check that jj lists this workspace and has recorded a valid parcela.yaml for this project."))?;
                        let evidence =
                            digest(&serde_json::to_vec(&(&plan.workspace, &plan.fingerprint))?);
                        (
                            view(&plan.directory, &plan.commit),
                            Action::Jj(plan, name.clone(), home),
                            evidence,
                        )
                    }
                    _ => anyhow::bail!("Choose a Git or jj checkout."),
                }
            }
            Request::Register(selection) => {
                let row = selected_sibling(item, &items, selection)?;
                let path = Path::new(row["path"].as_str().context("missing checkout")?);
                let new = verified_sibling(source, path, None, None, home).map_err(|_| {
                    anyhow!("Verify the checkout, project ID and parcela.yaml in your terminal.")
                })?;
                let candidate = &new.checkout;
                let evidence = digest(&serde_json::to_vec(&(
                    &candidate.identity,
                    &candidate.repository,
                    &new.fingerprint,
                ))?);
                let view = json!({"path":candidate.source,"root":row["root"],"name":candidate.label,"vcs":candidate.vcs,
                    "commit":row["git"]["head"].as_str().or(row["jj_commit"].as_str()),"branch":row["git"]["branch"],
                    "jj_workspace":row["jj_workspace"],"data_location":storage,"create":false});
                (
                    view,
                    Action::Register {
                        sibling: new,
                        selection: selection.clone(),
                    },
                    evidence,
                )
            }
        };
        source.validate()?;
        let proof = digest(&serde_json::to_vec(&(&view, evidence))?);
        Ok(Self {
            view,
            proof,
            action,
        })
    }

    fn register(self, account: &Account, source: &Checkout) -> Result<Value> {
        let new = match self.action {
            Action::Register { sibling, selection } => {
                // Authorization advances the source revision and can wait for
                // the paired peer. Recheck the selected branch and commit now.
                let items = Catalog::open(account, false)?.all(false)?;
                let current = items
                    .iter()
                    .find(|item| &item.checkout == source)
                    .context("workspace_changed")?;
                current.require_live_registration()?;
                selected_sibling(current, &items, &selection)?;
                sibling
            }
            Action::Jj(plan, name, home) => plan.create(source, &name, home)?,
            Action::Git(git, name, home) => {
                source.validate()?;
                let created = git.create(&source.source, &name)?;
                verified_sibling(source, &created.source, Some(&name), Some(&git), home)?
            }
        };
        new.register(account)?;
        Ok(json!({"workspace":new.checkout.id,"path":new.checkout.source}))
    }
}

pub(super) async fn prepare(
    account: Account,
    item: Item,
    session: &Session,
    request: Request,
) -> Result<Plan> {
    session.recheck().await?;
    let permit = WORKTREES
        .try_acquire()
        .map_err(|_| anyhow!("worktree_busy"))?;
    spawn_blocking(move || {
        let _permit = permit;
        Plan::review(&account, &item, &request)
    })
    .await?
}

pub(super) async fn apply(
    agent: Arc<Agent>,
    stamp: Stamp,
    request: Request,
    proof: String,
) -> Result<Value> {
    // Consume the current browser's one-use approval. Stamp::begin checks
    // this request's peer again under the operation lock before any change.
    stamp.session.recheck().await?;
    agent.browser.check(&stamp.session)?;
    let permit = WORKTREES
        .try_acquire()
        .map_err(|_| anyhow!("worktree_busy"))?;
    spawn_blocking(move || {
        let _permit=permit;
        let account=&agent.account;
        let id=stamp.workspace();
        let item=Catalog::open(account,false)?.get(id)?;
        let plan=Plan::review(account,&item,&request)?;
        ensure!(plan.proof==proof,"Worktree changed. Refresh the list and review again.");
        {
            // Never hold an active workspace's operation lock while a VCS command runs.
            let _op=Lock::acquire(&catalog::runtime(account,id).join("operation.lock"))?;
            agent.enrolled()?;
            tokio::runtime::Handle::current().block_on(stamp.begin(&agent,&item))?;
        }
        // VCS and manifest diagnostics may contain private data. Keep a
        // partial worktree for inspection. Never remove an existing path.
        plan.register(account,&item.checkout).map_err(|_| anyhow!(
            "Could not finish registration. Inspect the reviewed path and refresh the worktree list. Any created files were kept."
        ))
    }).await?
}

#[cfg(test)]
fn fixture_git(repo: &Path, args: &[&str]) -> Result<()> {
    let result = std::process::Command::new("git")
        .current_dir(repo)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", repo.parent().unwrap())
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()?;
    ensure!(result.status.success(), "failed to prepare Git fixture");
    Ok(())
}

#[cfg(test)]
fn registered_git(root: &Path, document: &str) -> Result<(Account, Catalog, Item)> {
    let repo = root.join("demo");
    private::directory(&repo)?;
    fixture_git(&repo, &["init", "--quiet"])?;
    std::fs::write(repo.join("parcela.yaml"), document)?;
    fixture_git(&repo, &["add", "parcela.yaml"])?;
    fixture_git(&repo, &["commit", "-m", "fixture"])?;
    let mut account = crate::machine::policy::tests::fixture().accounts.remove(0);
    let state = root.join("state");
    private::directory(&state)?;
    account.fixture_state = Some(state);
    let mut db = Catalog::open(&account, true)?;
    let item = db.register(&repo, None)?;
    Ok((account, db, item))
}

#[test]
fn registration_rechecks_the_selected_sibling_after_authorization() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let (account, db, item) = registered_git(
        &root,
        "version: 1\nproject: demo\nservices: {worker: {command: run}}",
    )?;
    let source = &item.checkout;
    let sibling = root.join("trial");
    fixture_git(&source.source, &["worktree", "add", "--detach", "../trial"])?;
    let approve = || -> Result<Plan> {
        let current = db.get(source.id)?;
        let listing = inspect_worktrees(&current, current.revision, &db.all(false)?)?;
        let selection = listing["worktrees"][1]["selection"].as_str().unwrap();
        let plan = Plan::review(&account, &current, &Request::Register(selection.into()))?;
        db.advance(source.id, current.revision)?;
        Ok(plan)
    };

    // Both a branch switch at the same commit and a new commit with the
    // same manifest invalidate the selection while authorization waits.
    let stale = approve()?;
    fixture_git(&sibling, &["switch", "-c", "feature"])?;
    assert!(stale.register(&account, source).is_err());
    let stale = approve()?;
    fixture_git(&sibling, &["commit", "--allow-empty", "-m", "new commit"])?;
    assert!(stale.register(&account, source).is_err());
    assert!(db.by_path(&sibling)?.is_none());

    approve()?.register(&account, source)?;
    assert!(db.by_path(&sibling)?.is_some_and(|i| i.lease.is_none()));
    Ok(())
}

#[test]
fn dashboard_git_registration_checks_the_materialized_manifest() -> Result<()> {
    use std::fs;
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let document = "version: 1\nproject: demo\nservices:\n  worker: {command: 'echo $Id$'}\n";
    let (owner, db, item) = registered_git(&root, document)?;
    let account = &owner;
    let repo = &item.checkout.source;
    let review = |name: &str| Plan::review(account, &item, &Request::Create(name.into()));
    let attrs = repo.join(".git/info/attributes");
    fs::create_dir_all(attrs.parent().unwrap())?;

    // Built-in ident expansion changes a command without changing HEAD or
    // the project ID. No hook, external filter or race is needed.
    let plan = review("changed")?;
    assert!(!plan.view.to_string().contains("echo"));
    fs::write(&attrs, "parcela.yaml ident\n")?;
    let error = plan.register(account, &item.checkout).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("differs from the reviewed Git revision")
    );
    assert!(!format!("{error:?}").contains("echo"));
    let kept = catalog::document(&root.join("demo-changed"))?;
    assert!(kept.contains("echo $Id: "));
    assert_eq!(
        Manifest::parse_native(&kept)?.project.id,
        item.checkout.project_id
    );
    assert!(db.all(false)? == std::slice::from_ref(&item));

    let plan = review("windows")?;
    fs::write(&attrs, "parcela.yaml text eol=crlf\n")?;
    plan.register(account, &item.checkout)?;
    let path = root.join("demo-windows");
    assert_eq!(catalog::document(&path)?, document.replace('\n', "\r\n"));
    let all = db.all(false)?;
    assert_eq!(all.len(), 2);
    assert!(
        all.iter()
            .any(|i| i.checkout.source == path && i.lease.is_none())
    );
    Ok(())
}
