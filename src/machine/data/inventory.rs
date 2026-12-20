use super::{
    Account, Manifest, Resource, Retained, Setup, Workspace, checkout_identity, home_workspace,
    private, retained::Notice,
};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, DirBuilder, File},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct Inventory {
    pub(super) enrollment: Uuid,
    pub(super) state: PathBuf,
    pub(super) home: PathBuf,
}

pub(super) struct View {
    pub id: Uuid,
    parent: PathBuf,
    pub resource: Option<Resource>,
    pub retained: Vec<Retained>,
    pub snapshot_names: Vec<String>,
}

pub(super) struct Review {
    pub matches: String,
    pub token: String,
}

impl View {
    pub(super) fn directory(&self) -> PathBuf {
        self.parent.join("data")
    }

    /// Bind consent to the exact list the owner saw. A newly reserved
    /// directory, restore, or intervening run also invalidates the dialog.
    pub fn review(&self) -> Result<Option<Review>> {
        if self
            .resource
            .as_ref()
            .is_some_and(|r| r.setup != Setup::Fresh)
        {
            return Ok(None);
        }
        let Some(matches) = self.unreviewed()? else {
            return Ok(None);
        };
        let token = crate::machine::policy::digest(&serde_json::to_vec(&(
            self.id,
            &self.parent,
            &self.resource,
            &matches,
        ))?);
        Ok(Some(Review { matches, token }))
    }

    fn unreviewed(&self) -> Result<Option<String>> {
        if self.retained.is_empty() {
            return Ok(None);
        }
        let digest = crate::machine::policy::digest;
        let matches = digest(&serde_json::to_vec(&self.retained)?);
        if self
            .resource
            .as_ref()
            .and_then(|r| r.reviewed_retention.as_ref())
            == Some(&matches)
        {
            return Ok(None);
        }
        Ok(Some(matches))
    }

    pub fn allow_start(&self) -> Result<()> {
        if let Some(resource) = &self.resource {
            ensure!(
                !matches!(resource.setup, Setup::Pending { .. }),
                "setup_uncertain: inspect the saved setup result and data for {} before retrying",
                self.id
            );
            ensure!(
                !resource.compose.as_ref().is_some_and(|c| c.cleanup_started),
                "Compose cleanup is pending, inspect resource {} before starting",
                self.id
            );
            if matches!(resource.setup, Setup::Complete { .. }) {
                return Ok(());
            }
        }
        self.allow_setup()
    }

    pub fn allow_setup(&self) -> Result<()> {
        if self.unreviewed()?.is_some() {
            anyhow::bail!(
                "retained_data: review {} and all matching records in the dashboard before setup",
                self.retained[0].filename()
            );
        }
        Ok(())
    }
}

impl Inventory {
    pub fn open(account: &Account) -> Result<Self> {
        // Never honor HOME, XDG settings or a project-supplied data root.
        account.proof()?;
        let home = account.home()?;
        ensure!(
            home.is_absolute() && home.canonicalize()? == home,
            "unsafe account home"
        );
        let state = account.state();
        private::existing_directory(&state)?;
        let inventory = Self {
            enrollment: account.id,
            home,
            state,
        };
        inventory.directory(false)?;
        Ok(inventory)
    }

    fn directory(&self, create: bool) -> Result<Option<PathBuf>> {
        self.owner_directory("resources", create)
    }

    /// Check every path component before walking into it. Existing .local
    /// and share directories can be public but only this UID can edit them.
    fn owner_directory(&self, leaf: &str, create: bool) -> Result<Option<PathBuf>> {
        let mut dir = self.home.clone();
        for part in ["", ".local", "share", "parcela", leaf] {
            if !part.is_empty() {
                dir.push(part);
            }
            if !exists(&dir)? {
                ensure!(!part.is_empty(), "missing account home");
                if !create {
                    return Ok(None);
                }
                match DirBuilder::new().mode(0o700).create(&dir) {
                    Ok(()) => File::open(dir.parent().context("missing parent")?)?.sync_all()?,
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(e) => return Err(e.into()),
                }
            }
            let m = fs::symlink_metadata(&dir)?;
            // SAFETY: geteuid has no preconditions.
            ensure!(
                m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o022 == 0,
                "insecure account data directory {}",
                dir.display()
            );
        }
        private::existing_directory(&dir)?;
        Ok(Some(dir))
    }

    pub fn lock(&self) -> Result<private::Lock> {
        let dir = self.directory(true)?.context("missing data inventory")?;
        private::Lock::wait(&dir.join("inventory.lock"))
    }

    pub fn runtime(&self, id: Uuid) -> PathBuf {
        self.state.join("workspaces").join(id.to_string())
    }

    pub fn list(&self) -> Result<Vec<Resource>> {
        self.records().map(|(resources, _)| resources)
    }

    fn records(&self) -> Result<(Vec<Resource>, Vec<Notice>)> {
        let Some(dir) = self.directory(false)? else {
            return Ok(Default::default());
        };
        let mut list = Vec::new();
        let mut notices = Vec::new();
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                let resource = read(&path)?;
                ensure!(
                    path.file_name().unwrap() == format!("{}.json", resource.id).as_str(),
                    "invalid data record {}",
                    path.display()
                );
                list.push(resource);
            } else if path.extension().is_some_and(|ext| ext == "retained") {
                notices.push(Notice::read(&path)?);
            }
        }
        list.sort_by_key(|r| r.id);
        Ok((list, notices))
    }

    pub fn get(&self, id: Uuid) -> Result<Option<Resource>> {
        let Some(dir) = self.directory(false)? else {
            return Ok(None);
        };
        let path = dir.join(format!("{id}.json"));
        if !exists(&path)? {
            return Ok(None);
        }
        let resource = read(&path)?;
        ensure!(resource.id == id, "data inventory ID mismatch");
        Ok(Some(resource))
    }

    pub fn save(&self, resource: &Resource) -> Result<()> {
        let dir = self.directory(false)?.context("missing data inventory")?;
        ensure!(
            resource.enrollment == self.enrollment && !resource.id.is_nil(),
            "cannot assign a different account's data"
        );
        let path = dir.join(format!("{}.json", resource.id));
        let encoded = serde_json::to_vec_pretty(resource)?;
        ensure!(
            encoded.len() < 4_000_000,
            "data inventory entry exceeds 4 MB"
        );
        private::write_bytes(&path, &encoded)
    }

    pub fn check_home(&self, workspace: &Workspace) -> Result<()> {
        ensure!(
            workspace
                .checkout
                .data_home
                .as_ref()
                .is_none_or(|home| home.as_os_str() == self.home.as_os_str()),
            "account home changed, inspect the original workspace data before proceeding"
        );
        Ok(())
    }

    pub fn data_parent(&self, workspace: &Workspace) -> Result<PathBuf> {
        self.check_home(workspace)?;
        let id = workspace.checkout.id;
        ensure!(!id.is_nil(), "invalid workspace identity");
        if workspace.checkout.data_home.is_some() {
            return Ok(home_workspace(&self.home, id));
        }
        Ok(self.runtime(id))
    }

    pub fn prepare_parent(&self, workspace: &Workspace) -> Result<PathBuf> {
        let id = workspace.checkout.id;
        let parent = self.data_parent(workspace)?;
        private::existing_directory(&self.state)?;
        private::existing_directory(&self.state.join("workspaces"))?;
        private::existing_directory(&self.runtime(id))?;
        if workspace.checkout.data_home.is_some() {
            let root = self
                .owner_directory("workspaces", true)?
                .context("missing home workspace directory")?;
            private::directory(&parent)?;
            File::open(root)?.sync_all()?;
        }
        Ok(parent)
    }

    /// Only the recorded directory can hold data. A second directory under
    /// the other root is ambiguous even if the current registration is fresh.
    pub fn check_paths(&self, id: Uuid, record: Option<&Resource>) -> Result<()> {
        private::existing_directory(&self.state)?;
        let workspaces = self.state.join("workspaces");
        if exists(&workspaces)? {
            private::existing_directory(&workspaces)?;
        }
        self.owner_directory("workspaces", false)?;
        let runtime = self.runtime(id);
        let mut found = false;
        for parent in [&runtime, &home_workspace(&self.home, id)] {
            if !exists(parent)? {
                continue;
            }
            private::existing_directory(parent)?;
            let data = parent.join("data");
            if !exists(&data)? {
                continue;
            }
            ensure!(
                record.is_some_and(|r| r.data.as_os_str() == data.as_os_str()),
                "retained_data: {} lacks a matching inventory record, inspect before setup",
                data.display()
            );
            private::existing_directory(&data)?;
            found = true;
        }
        if let Some(record) = record {
            private::existing_directory(&runtime)?;
            ensure!(
                found
                    && record.runtime_identity == checkout_identity(&runtime)?
                    && record.data_identity == checkout_identity(&record.data)?,
                "workspace data was replaced, inspect {} before proceeding",
                record.data.display()
            );
        }
        Ok(())
    }

    pub fn inspect(&self, workspace: &Workspace, manifest: &Manifest) -> Result<View> {
        self.inspect_source(workspace, manifest, None)
    }

    pub fn reconnect(
        &self,
        previous: &Path,
        workspace: &Workspace,
        manifest: &Manifest,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let view = self.inspect_source(workspace, manifest, Some(previous))?;
        let Some(mut record) = view.resource else {
            return view.allow_start();
        };
        if record.source != workspace.checkout.source {
            record.source.clone_from(&workspace.verified()?.source);
            self.save(&record)?;
        }
        Ok(())
    }

    fn inspect_source(
        &self,
        workspace: &Workspace,
        manifest: &Manifest,
        previous: Option<&Path>,
    ) -> Result<View> {
        let checkout = workspace.verified()?;
        let id = checkout.id;
        ensure!(
            checkout.project_id == manifest.project.id,
            "project identity changed"
        );
        let mut view = View {
            id,
            parent: self.data_parent(workspace)?,
            resource: None,
            retained: Vec::new(),
            snapshot_names: Vec::new(),
        };
        let (resources, notices) = self.records()?;
        for record in resources {
            if record.id == id {
                ensure!(
                    record.enrollment == self.enrollment && record.project == checkout.project_id,
                    "resource belongs to another enrollment or project"
                );
                ensure!(
                    record.checkout_identity == checkout.identity
                        && (record.source == checkout.source
                            || Some(record.source.as_path()) == previous),
                    "the checkout was moved or replaced, inspect its data before proceeding"
                );
                ensure!(
                    record.data == view.directory(),
                    "workspace data path changed"
                );
                view.resource = Some(record);
            } else if record.source == checkout.source
                || record.checkout_identity == checkout.identity
                || (record.enrollment != self.enrollment && record.project == checkout.project_id)
            {
                view.retained.push(Retained::from(record));
            } else if record.enrollment == self.enrollment && record.project == checkout.project_id
            {
                // Bound the number of snapshot manifests the dashboard may open.
                // A longer inventory still supports review by exact name.
                const LIMIT: usize = 8;
                let remaining = LIMIT - view.snapshot_names.len();
                view.snapshot_names
                    .extend(record.snapshots.into_keys().take(remaining));
            }
        }
        view.retained
            .extend(notices.into_iter().filter_map(|notice| {
                notice.matching(&checkout.source, &checkout.identity, &checkout.project_id)
            }));
        view.retained.sort_by(|a, b| a.id.cmp(&b.id));
        self.check_paths(id, view.resource.as_ref())?;
        Ok(view)
    }

    /// A crash after the new directory was created but before publication of
    /// the record leaves unclaimed data. The next inspection refuses adoption.
    pub fn claim(
        &self,
        workspace: &Workspace,
        manifest: &Manifest,
        restored: Option<&str>,
    ) -> Result<Resource> {
        let checkout = workspace.verified()?;
        let id = checkout.id;
        let runtime = self.runtime(id);
        let parent = self.prepare_parent(workspace)?;
        let data = parent.join("data");
        if restored.is_none() {
            DirBuilder::new().mode(0o700).create(&data)?;
            File::open(&parent)?.sync_all()?;
        }
        private::existing_directory(&data)?;
        let record = Resource {
            id,
            enrollment: self.enrollment,
            project: checkout.project_id.clone(),
            source: checkout.source.clone(),
            checkout_identity: checkout.identity.clone(),
            runtime_identity: checkout_identity(&runtime)?,
            data_identity: checkout_identity(&data)?,
            data,
            declared: manifest.data.clone(),
            setup: Setup::Fresh,
            reviewed_retention: None,
            generation: 0,
            snapshots: Default::default(),
            restored_from: restored.map(str::to_owned),
            compose: None,
        };
        Ok(record)
    }
}

fn read(path: &Path) -> Result<Resource> {
    ensure!(
        fs::symlink_metadata(path)?.nlink() == 1,
        "linked data inventory"
    );
    let record: Resource = private::read_json(path)?;
    ensure!(
        !record.id.is_nil() && !record.enrollment.is_nil(),
        "invalid inventory ownership"
    );
    ensure!(
        match record.setup {
            Setup::Fresh => record.generation >= 0,
            Setup::Pending { generation } => generation > 0 && generation == record.generation,
            Setup::Complete { generation } => generation > 0 && generation <= record.generation,
        },
        "invalid setup record for {}",
        record.id
    );
    Ok(record)
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
