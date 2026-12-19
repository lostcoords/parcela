//! Every managed entry has a protected parent. We never recurse into a
//! developer or service-owned directory, even during uninstall.
use crate::machine::policy::*;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata, Permissions},
    io::{self, Read, Seek, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[cfg(target_os = "linux")]
pub const CONFIG: &str = "/etc/parcela";
pub const LINK: &str = "/usr/local/bin/parcela";
#[cfg(target_os = "linux")]
pub const RECEIPT: &str = "/var/lib/parcela/installation.json";
#[cfg(target_os = "linux")]
pub const RETIRED: &str = "/var/lib/parcela/retired";

#[cfg(target_os = "macos")]
pub const CONFIG: &str = "/Library/Application Support/Parcela";
#[cfg(target_os = "macos")]
pub const RECEIPT: &str = "/private/var/db/parcela/installation.json";
#[cfg(target_os = "macos")]
pub const RETIRED: &str = "/private/var/db/parcela/retired";

pub type Documents = BTreeMap<String, String>;
pub type Links = BTreeMap<String, String>;

/// If a parent is missing we can safely plan creation. A link, including a
/// dangling one, is an occupied entry, never evidence of an absent path.
pub fn inspect(path: &Path) -> Result<Option<Metadata>> {
    ensure!(path.is_absolute(), "absolute installation path required");
    let mut current = PathBuf::new();
    for component in path.components() {
        ensure!(
            matches!(
                component,
                std::path::Component::RootDir | std::path::Component::Normal(_)
            ),
            "invalid installation path"
        );
        current.push(component);
        let metadata = match fs::symlink_metadata(&current) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if current == path {
            return Ok(Some(metadata));
        }
        ensure!(
            metadata.is_dir() && metadata.uid() == 0 && metadata.mode() & 0o022 == 0,
            "unprotected installation directory {}",
            current.display()
        );
        #[cfg(target_os = "macos")]
        check_admin_acl(&current)?;
    }
    anyhow::bail!("invalid installation path")
}

pub fn parents(path: &Path) -> Result<()> {
    if inspect(path)?.is_none() {
        parents(path.parent().context("cannot create root")?)?;
        fs::DirBuilder::new().mode(0o755).create(path)?;
        fs::set_permissions(path, Permissions::from_mode(0o755))?;
    }
    admin_directory(path)
}

#[derive(Clone)]
pub struct Directory {
    pub path: PathBuf,
    pub uid: u32,
    pub gid: u32,
    pub mode: u32,
    #[cfg(target_os = "macos")]
    account: Option<uuid::Uuid>,
}

impl Directory {
    pub fn new(path: impl Into<PathBuf>, uid: u32, gid: u32, mode: u32) -> Self {
        Self {
            path: path.into(),
            uid,
            gid,
            mode,
            #[cfg(target_os = "macos")]
            account: None,
        }
    }

    #[cfg(target_os = "macos")]
    pub fn grant_search(mut self, uuid: uuid::Uuid) -> Self {
        self.account = Some(uuid);
        self
    }

    pub fn present(&self) -> Result<bool> {
        let Some(metadata) = inspect(&self.path)? else {
            return Ok(false);
        };
        ensure!(
            metadata.is_dir()
                && metadata.uid() == self.uid
                && metadata.gid() == self.gid
                && metadata.mode() & 0o7777 == self.mode,
            "unexpected ownership or mode at {}",
            self.path.display()
        );
        #[cfg(target_os = "macos")]
        macos::path_acl(&self.path, self.account, self.account.is_some())?;
        Ok(true)
    }

    pub fn create(&self) -> Result<()> {
        if self.present()? {
            return Ok(());
        }
        let parent = self.path.parent().context("missing parent")?;
        parents(parent)?;
        // Publish the new empty directory only once its permissions are final.
        let staging = tempfile::tempdir_in(parent)?;
        fs::set_permissions(staging.path(), Permissions::from_mode(0o700))?;
        std::os::unix::fs::chown(staging.path(), Some(self.uid), Some(self.gid))?;
        fs::set_permissions(staging.path(), Permissions::from_mode(self.mode))?;
        #[cfg(target_os = "macos")]
        if let Some(uuid) = self.account {
            let file = File::open(staging.path())?;
            macos::grant(&file, uuid, true)?;
            file.sync_all()?;
        }
        fs::rename(staging.path(), &self.path)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    }
}

fn hash(mut file: &File) -> Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub fn signer_digest() -> Result<String> {
    hash(&admin_file(&Path::new(SIGNER).join("issuer.pem"))?)
}

pub struct Artifact {
    source: File,
    pub sha256: String,
}

impl Artifact {
    pub fn inspect() -> Result<Self> {
        let source = running_file(&super::invocation()?)?;
        let sha256 = hash(&source)?;
        Ok(Self { source, sha256 })
    }

    pub fn install(&mut self) -> Result<()> {
        if !installed_artifact(&self.sha256)? {
            self.install_at(Path::new(EXECUTABLE))?;
        }
        Ok(())
    }

    pub(super) fn install_at(&mut self, target: &Path) -> Result<()> {
        self.source.rewind()?;
        let mut stage = NamedTempFile::new_in(target.parent().unwrap())?;
        io::copy(&mut self.source, &mut stage)?;
        stage.as_file_mut().rewind()?;
        ensure!(
            hash(stage.as_file())? == self.sha256,
            "staged executable changed during installation"
        );
        commit(stage, target, 0o755, 0)
    }
}

pub fn installed_artifact(sha256: &str) -> Result<bool> {
    artifact_at(Path::new(EXECUTABLE), sha256)
}

pub(super) fn artifact_at(path: &Path, sha256: &str) -> Result<bool> {
    Ok(inspect(path)?.is_some() && hash(&admin_file(path)?)? == sha256)
}

pub fn check_binary(allowed: &[&str]) -> Result<bool> {
    let path = Path::new(EXECUTABLE);
    let Some(m) = inspect(path)? else {
        return Ok(false);
    };
    ensure!(
        !allowed.is_empty()
            && m.mode() & 0o7777 == 0o755
            && allowed.contains(&hash(&admin_file(path)?)?.as_str()),
        "unrecognized executable at {EXECUTABLE}"
    );
    Ok(true)
}

pub fn matches(path: &Path, allowed: &[&str]) -> Result<bool> {
    let Some(metadata) = inspect(path)? else {
        return Ok(false);
    };
    ensure!(
        !allowed.is_empty() && allowed.contains(&digest(read_admin(path)?.as_bytes()).as_str()),
        "unrecognized file at {}",
        path.display()
    );
    Ok(metadata.gid() == 0 && metadata.mode() & 0o7777 == 0o644)
}

pub fn linked(path: &Path, target: &str) -> Result<bool> {
    let Some(m) = inspect(path)? else {
        return Ok(false);
    };
    ensure!(
        m.is_symlink() && m.uid() == 0 && fs::read_link(path)? == Path::new(target),
        "unrecognized link at {}",
        path.display()
    );
    Ok(true)
}

pub fn link(path: &Path, target: &str) -> Result<()> {
    if !linked(path, target)? {
        let parent = path.parent().unwrap();
        parents(parent)?;
        symlink(target, path)?;
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

fn commit(stage: NamedTempFile, path: &Path, mode: u32, gid: u32) -> Result<()> {
    std::os::unix::fs::chown(stage.path(), Some(0), Some(gid))?;
    stage
        .as_file()
        .set_permissions(Permissions::from_mode(mode))?;
    stage.as_file().sync_all()?;
    stage.persist(path)?;
    File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}

pub fn write(path: &Path, text: &str, mode: u32, gid: u32) -> Result<()> {
    let parent = path.parent().context("invalid file path")?;
    admin_directory(parent)?;
    if let Some(m) = inspect(path)?
        && read_admin(path)? == text
        && m.mode() & 0o7777 == mode
        && m.gid() == gid
    {
        return Ok(());
    }
    let mut stage = NamedTempFile::new_in(parent)?;
    stage.write_all(text.as_bytes())?;
    commit(stage, path, mode, gid)
}

pub(super) fn write_proof(account: &Account, proof: &str) -> Result<()> {
    let path = account.proof_file();
    #[cfg(target_os = "linux")]
    write(&path, proof, 0o440, account.proof_gid)?;
    #[cfg(target_os = "macos")]
    if inspect(&path)?.is_none() {
        let mut tmp = NamedTempFile::new_in(account.directory())?;
        tmp.write_all(proof.as_bytes())?;
        std::os::unix::fs::chown(tmp.path(), Some(0), Some(0))?;
        let file = tmp.as_file();
        file.set_permissions(Permissions::from_mode(0o400))?;
        macos::grant(file, account.os_uuid, false)?;
        file.sync_all()?;
        tmp.persist_noclobber(&path)?;
        File::open(account.directory())?.sync_all()?;
    }
    let actual = account.read_proof()?;
    ensure!(actual == proof, "enrollment proof changed during setup");
    account.verify(&actual)
}

pub fn remove(path: &Path) -> Result<()> {
    if inspect(path)?.is_some() {
        fs::remove_file(path)?;
        File::open(path.parent().unwrap())?.sync_all()?;
    }
    Ok(())
}

/// Preserve a service's or developer's entire tree behind a root-only
/// parent, using rename on the same filesystem. Never traverse its contents.
pub fn retire(path: &Path, dest: &Path) -> Result<()> {
    if inspect(path)?.is_some() {
        ensure!(
            inspect(dest)?.is_none(),
            "retirement destination already occupied"
        );
        let parent = dest.parent().unwrap();
        Directory::new(parent, 0, 0, 0o700).create()?;
        fs::rename(path, dest)?;
        File::open(parent)?.sync_all()?;
        File::open(path.parent().unwrap())?.sync_all()?;
    }
    Ok(())
}
