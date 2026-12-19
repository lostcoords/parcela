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
        workspace::checkout_identity,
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
    created: Option<(&GitSibling, &str)>,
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
    let name = if let Some((git, name)) = created {
        git.verify_manifest(&text)?;
        Some(name)
    } else {
        None
    };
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
                let evidence = digest(&git.manifest);
                (view, Action::Create(git, name.clone(), home), evidence)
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
                (view, Action::Register(candidate, document), evidence)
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
                verified_sibling(source, &created.source, Some((&git, &name)), home)?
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

#[test]
fn dashboard_git_registration_checks_the_materialized_manifest() -> Result<()> {
    use std::{fs, process::Command};

    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let repo = root.join("demo");
    private::directory(&repo)?;
    let git = |args: &[&str]| -> Result<()> {
        let result = Command::new("git")
            .current_dir(&repo)
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", &root)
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
    };
    git(&["init", "--quiet"])?;
    let document = "version: 1\nproject: demo\nservices:\n  worker: {command: 'echo $Id$'}\n";
    fs::write(repo.join("parcela.yaml"), document)?;
    git(&["add", "parcela.yaml"])?;
    git(&["commit", "-m", "fixture"])?;

    let mut machine = crate::machine::policy::tests::fixture();
    let account = &mut machine.accounts[0];
    let state = root.join("state");
    private::directory(&state)?;
    account.fixture_state = Some(state);
    let mut db = Catalog::open(account, true)?;
    let item = db.register(&repo, None)?;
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
