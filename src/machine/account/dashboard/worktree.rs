//! Local, explicit sibling registration. The browser supplies a short name or
//! an opaque selection from the registered repository's own inventory.
use super::{Agent, browser::Session, confirmation::Stamp};
use crate::{
    machine::{
        account::{
            Settings,
            catalog::{self, Catalog, Checkout, Item},
        },
        checkout::{Repository, inspect_worktrees},
        policy::{Account, digest},
    },
    project::{checkout::GitSibling, config::Manifest},
    state::{
        private::{self, Lock},
        registry::checkout_identity,
    },
};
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
    Create(GitSibling, String, Option<PathBuf>),
    Register(Checkout, String),
}

fn verified_sibling(
    source: &Checkout,
    path: &Path,
    name: Option<&str>,
    home: Option<PathBuf>,
) -> Result<(Checkout, String)> {
    source.validate()?;
    let identity = checkout_identity(path)?;
    let repo = Repository::locate(&source.source)?;
    let sibling = Repository::locate(path)?;
    ensure!(
        repo.root != sibling.root
            && repo.includes(&sibling)
            && source.source.strip_prefix(repo.root)? == path.strip_prefix(sibling.root)?,
        "wrong sibling"
    );
    let text = catalog::document(path)?;
    let manifest = Manifest::parse_native(&text)?;
    ensure!(manifest.project.id == source.project_id, "project_changed");
    let candidate = Checkout::candidate(path, identity, name, home, &manifest)?;
    Ok((candidate, digest(text.as_bytes())))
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
                ensure!(
                    source.vcs == "git",
                    "Use parcela create in your terminal for jj."
                );
                crate::project::config::dns_label(name).map_err(|_| {
                    anyhow!("Use a short lowercase name with letters, numbers or internal hyphens.")
                })?;
                let paths: Vec<_> = items.into_iter().map(|i| i.checkout.source).collect();
                let git = GitSibling::review(&source.source, &source.project_id, name, &paths)
                    .map_err(|_| anyhow!("Choose an unused name and commit a valid parcela.yaml for this project in Git. Remove project sharing settings."))?;
                let relative = source
                    .source
                    .strip_prefix(Repository::locate(&source.source)?.root)?;
                let mut path = git.directory.clone();
                if !relative.as_os_str().is_empty() {
                    path.push(relative);
                }
                let view = json!({"path": path, "root":git.directory,"name":name,"commit":git.commit,"vcs":"git",
                    "data_location":storage,"create":true});
                (view, Action::Create(git, name.clone(), home), None)
            }
            Request::Register(selection) => {
                let listing = inspect_worktrees(item, item.revision, &items)?;
                let row = listing["worktrees"]
                    .as_array()
                    .context("inventory unavailable")?
                    .iter()
                    .find(|row| {
                        row["state"] == "unregistered"
                            && row["selection"].as_str() == Some(selection)
                    })
                    .context("Worktree changed. Refresh the list and review again.")?;
                let path = Path::new(row["path"].as_str().context("missing checkout")?);
                let (candidate, document) =
                    verified_sibling(source, path, None, home).map_err(|_| {
                        anyhow!(
                            "Verify the checkout, project ID and parcela.yaml in your terminal."
                        )
                    })?;
                let evidence = digest(&serde_json::to_vec(&(
                    &candidate.identity,
                    &candidate.repository,
                    &document,
                ))?);
                let view = json!({"path":candidate.source,"root":row["root"],"name":candidate.label,"vcs":candidate.vcs,
                    "commit":row["git"]["head"].as_str().or(row["jj_commit"].as_str()),"branch":row["git"]["branch"],
                    "jj_workspace":row["jj_workspace"],"data_location":storage,"create":false});
                (view, Action::Register(candidate, document), Some(evidence))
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
        let (new, fingerprint) = match self.action {
            Action::Register(checkout, document) => (checkout, document),
            Action::Create(git, name, home) => {
                source.validate()?;
                let created = git.create(&source.source, &name)?;
                verified_sibling(source, &created.source, Some(&name), home)?
            }
        };
        new.confirmed(Some(&fingerprint))?;
        ensure!(
            Catalog::open(account, true)?.insert_new(&new)?,
            "workspace_changed"
        );
        private::directory(&catalog::runtime(account, new.id))?;
        Ok(json!({"workspace":new.id,"path":new.source}))
    }
}

pub(super) async fn prepare(
    account: Account,
    item: Item,
    session: &Session,
    request: Request,
) -> Result<Plan> {
    ensure!(
        matches!(session, Session::Local(_)),
        "local_confirmation_required"
    );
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
    ensure!(
        matches!(stamp.session, Session::Local(_)),
        "local_confirmation_required"
    );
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
            // Never hold an active workspace's operation lock while Git runs.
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
