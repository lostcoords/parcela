//! Machine policy is independent of project and account configuration. The
//! only input to the services is an administrator-owned installation.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};
use uuid::Uuid;

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub(in crate::machine) mod tailnet;
#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
pub use tailnet::{Dashboard, Naming, Service, Tailnet, Zone};
#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(target_os = "macos")]
pub use macos::ServiceIds;
#[cfg(target_os = "macos")]
use macos::local_user;

#[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
pub(super) mod review;
#[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
pub use review::Review;

pub const EXECUTABLE: &str = "/opt/parcela/bin/parcela";
pub(super) const MAX_RUNS: usize = 1024;
pub(super) const MAX_NAMES: usize = 2048;

#[cfg(not(target_os = "macos"))]
mod paths {
    pub const POLICY: &str = "/etc/parcela/machine.yaml";
    pub const STATE: &str = "/var/lib/parcela";
    pub const APPROVALS: &str = "/var/lib/parcela/approvals";
    pub const EDGE_STATE: &str = "/var/lib/parcela/edge";
    pub const EDGE_SOCKET: &str = "/run/parcela/edge/control.sock";
    pub const ISSUER_SOCKET: &str = "/run/parcela/issuer/sign.sock";
    pub const SIGNER: &str = "/var/lib/parcela/signer";
    pub const MAINTENANCE: &str = "/var/lib/parcela/maintenance";
    pub const ANCHOR: &str = "/etc/parcela/root.crt";
    pub const ARCHIVE: &str = "/etc/parcela/anchors";
    pub const RUNTIME: &str = "/run/parcela";
}

#[cfg(target_os = "macos")]
mod paths {
    // /var and /etc are links on Darwin. /private/var/run permits group
    // writes. Use the physical paths and a protected persistent socket tree.
    pub const POLICY: &str = "/Library/Application Support/Parcela/machine.yaml";
    pub const STATE: &str = "/private/var/db/parcela";
    pub const APPROVALS: &str = "/private/var/db/parcela/approvals";
    pub const EDGE_STATE: &str = "/private/var/db/parcela/edge";
    pub const EDGE_SOCKET: &str = "/private/var/db/parcela/run/edge/control.sock";
    pub const ISSUER_SOCKET: &str = "/private/var/db/parcela/run/issuer/sign.sock";
    pub const SIGNER: &str = "/private/var/db/parcela/signer";
    pub const MAINTENANCE: &str = "/private/var/db/parcela/maintenance";
    pub const ANCHOR: &str = "/Library/Application Support/Parcela/root.crt";
    pub const ARCHIVE: &str = "/Library/Application Support/Parcela/anchors";
    pub const RUNTIME: &str = "/private/var/db/parcela/run";
}
pub use paths::*;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    pub schema: u32,
    pub id: Uuid,
    pub revision: u64,
    pub edge_uid: u32,
    pub issuer_uid: u32,
    #[cfg(target_os = "macos")]
    pub service_ids: ServiceIds,
    pub local: Local,
    pub backend: Backend,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan: Option<crate::ingress::lan::Network>,
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailnet: Option<Tailnet>,
    pub accounts: Vec<Account>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Local {
    pub port: u16,
    /// Also answer on 443, and use addresses without a port.
    #[serde(
        default,
        alias = "dashboard_443",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub https_443: bool,
}

impl Default for Local {
    fn default() -> Self {
        Self {
            port: 1443,
            https_443: false,
        }
    }
}

impl Local {
    pub fn extra(self) -> bool {
        self.https_443 && self.port != 443
    }

    /// The port in every local address. The main port keeps working too.
    pub fn public(self) -> u16 {
        if self.https_443 { 443 } else { self.port }
    }

    pub fn ports(self) -> impl Iterator<Item = u16> {
        std::iter::once(self.port).chain(self.extra().then_some(443))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Backend {
    /// First backend TCP port.
    #[cfg_attr(test, schemars(range(min = 1024, max = 65535)))]
    pub first: u16,
    /// Last backend TCP port. The range must leave a port available after excluding local.port.
    #[cfg_attr(test, schemars(range(min = 1024, max = 65535)))]
    pub last: u16,
}

impl Default for Backend {
    fn default() -> Self {
        Self {
            first: 20_000,
            last: 29_999,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Account {
    #[cfg(test)]
    #[serde(skip)]
    pub(super) fixture_state: Option<PathBuf>,
    pub id: Uuid,
    pub alias: String,
    pub login: String,
    pub uid: u32,
    pub gid: u32,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_lan: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub headless: bool,
    pub streams: usize,
    pub max_runs: usize,
    pub max_names: usize,
    #[cfg(not(target_os = "macos"))]
    pub(super) proof_gid: u32,
    #[cfg(target_os = "macos")]
    pub(super) os_uuid: Uuid,
    pub(super) proof_sha256: String,
}

impl Machine {
    pub fn load() -> Result<Self> {
        let machine = Self::parse(&read_admin(Path::new(POLICY))?).context(POLICY)?;
        #[cfg(target_os = "macos")]
        machine
            .service_ids
            .verify(machine.edge_uid, machine.issuer_uid)?;
        Ok(machine)
    }

    pub(super) fn parse(text: &str) -> Result<Self> {
        let options = serde_saphyr::options! {
            alias_limits: serde_saphyr::alias_limits! { max_total_replayed_events: 0 },
        };
        let machine: Self = serde_saphyr::from_str_with_options(text, options)?;
        machine.validate()?;
        Ok(machine)
    }

    pub fn account(&self, uid: u32) -> Result<&Account> {
        let account = self.accounts.iter().find(|a| a.uid == uid).context(
            "account_not_enrolled: ask an administrator to run parcela install --account",
        )?;
        ensure!(
            account.enabled,
            "account_disabled: administrator re-enrollment required"
        );
        Ok(account)
    }

    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == 1
                && !self.id.is_nil()
                && self.revision > 0
                && i64::try_from(self.revision).is_ok(),
            "invalid machine schema, id or revision"
        );
        ensure!(
            self.edge_uid != 0 && self.issuer_uid != 0 && self.edge_uid != self.issuer_uid,
            "edge and issuer require distinct service identities"
        );
        validate_ports(self.local.port, self.backend)?;
        if let Some(network) = &self.lan {
            ensure!(
                cfg!(all(target_os = "linux", feature = "native-lan")),
                "LAN sharing unavailable in this build"
            );
            ensure!(
                self.local.port >= 1024,
                "the LAN candidate requires an unprivileged HTTPS port"
            );
            network.validate()?;
        }
        ensure!(self.accounts.len() <= 1024, "too many account enrollments");
        let mut names = 0;
        let mut aliases = HashSet::new();
        let mut logins = HashSet::new();
        let mut ids = HashSet::from([self.id]);
        #[cfg(target_os = "macos")]
        for guid in self
            .service_ids
            .edge
            .into_iter()
            .chain(self.service_ids.issuer)
        {
            ensure!(
                !guid.is_nil() && ids.insert(guid),
                "invalid or repeated service UUID"
            );
        }
        let mut uids = HashSet::from([0, self.edge_uid, self.issuer_uid]);
        #[cfg(not(target_os = "macos"))]
        let mut groups = HashSet::new();
        let mut digests = HashSet::new();
        for a in &self.accounts {
            validate_login(&a.login)?;
            validate_alias(&a.alias)?;
            ensure!(
                logins.insert(&a.login) && aliases.insert(&a.alias) && uids.insert(a.uid),
                "duplicate or reserved account login, alias or uid for {}",
                a.login
            );
            ensure!(
                !a.id.is_nil() && ids.insert(a.id) && a.gid != 0,
                "invalid account id or primary gid for {}",
                a.login
            );
            ensure!(
                a.proof_sha256.len() == 64
                    && a.proof_sha256.as_bytes().iter().all(u8::is_ascii_hexdigit)
                    && digests.insert(&a.proof_sha256),
                "invalid or repeated enrollment digest for {}",
                a.login
            );
            #[cfg(target_os = "macos")]
            ensure!(
                !a.os_uuid.is_nil() && ids.insert(a.os_uuid),
                "invalid or repeated local identity for {}",
                a.login
            );
            #[cfg(not(target_os = "macos"))]
            ensure!(
                a.proof_gid != 0 && (!a.enabled || groups.insert(a.proof_gid)),
                "invalid or repeated proof group for {}",
                a.login
            );
            ensure!(
                (1..=4096).contains(&a.streams)
                    && (1..=MAX_RUNS).contains(&a.max_runs)
                    && (1..=MAX_NAMES).contains(&a.max_names),
                "invalid streams, max_runs or max_names for {}",
                a.login
            );
            ensure!(
                !a.allow_lan || (a.enabled && self.lan.is_some()),
                "LAN permission requires an enabled account and an explicit private network"
            );
            ensure!(
                !a.headless
                    || (a.enabled && cfg!(all(target_os = "linux", feature = "native-headless"))),
                "headless requires an enabled account and Linux native-headless support"
            );
            if a.enabled {
                names += a.max_names + 1; // Include the account dashboard.
            }
        }
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        if let Some(tailnet) = &self.tailnet {
            tailnet.validate(self)?;
        }
        ensure!(
            names <= 65_536,
            "requested names exceed the installation limit"
        );
        #[cfg(not(target_os = "macos"))]
        ensure!(
            self.accounts.iter().all(|a| !groups.contains(&a.gid)),
            "a proof group cannot be an account's primary group"
        );
        Ok(())
    }
}

pub(super) fn validate_ports(port: u16, backend: Backend) -> Result<()> {
    ensure!(
        port == 443 || port >= 1024,
        "local.port must be 443 or an unprivileged TCP port"
    );
    ensure!(
        backend.first >= 1024 && backend.first <= backend.last,
        "invalid backend.first or backend.last"
    );
    ensure!(
        backend.first != port || backend.last != port,
        "backend must leave a port free after excluding local.port"
    );
    Ok(())
}

pub(super) fn validate_login(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 32
            && !name.starts_with('-')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            && !matches!(
                name,
                "root"
                    | "nobody"
                    | "parcela-edge"
                    | "parcela-issuer"
                    | "parcela-review"
                    | "_parcela_edge"
                    | "_parcela_issuer"
            ),
        "unsupported local login name {name:?}"
    );
    Ok(())
}

pub(super) fn validate_alias(alias: &str) -> Result<()> {
    crate::project::config::dns_label(alias).context("invalid account alias")?;
    ensure!(
        !matches!(
            alias,
            "root"
                | "localhost"
                | "parcela"
                | "parcela-dashboard"
                | "dashboard"
                | "control"
                | "review"
                | "preview"
        ),
        "reserved account alias {alias:?}"
    );
    Ok(())
}

impl Account {
    pub(super) fn runtime_root(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        return Path::new(RUNTIME).join(self.id.simple().to_string());
        #[cfg(not(target_os = "macos"))]
        Path::new(RUNTIME).join(self.id.to_string())
    }

    pub fn runtime(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        return self.runtime_root().join("ipc");
        #[cfg(not(target_os = "macos"))]
        self.runtime_root()
    }

    pub(super) fn directory(&self) -> PathBuf {
        Path::new(STATE).join("accounts").join(self.id.to_string())
    }

    pub fn state(&self) -> PathBuf {
        #[cfg(test)]
        if let Some(state) = &self.fixture_state {
            return state.clone();
        }
        self.directory().join("state")
    }

    pub(super) fn approvals_root(&self) -> PathBuf {
        Path::new(APPROVALS).join(self.id.to_string())
    }

    /// Only this account can endorse names. The issuer reads these files
    /// through its own group; the edge has no filesystem access.
    pub fn approvals(&self) -> PathBuf {
        #[cfg(target_os = "macos")]
        return self.approvals_root().join("names");
        #[cfg(not(target_os = "macos"))]
        self.approvals_root()
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn proof_group(&self) -> String {
        proof_group(self.id)
    }

    pub(super) fn proof_file(&self) -> PathBuf {
        self.directory().join("proof")
    }

    #[cfg(target_os = "macos")]
    pub(super) fn verify_container(&self, parent: &Path, gid: u32) -> Result<()> {
        admin_directory(parent)?;
        let metadata = fs::symlink_metadata(parent)?;
        let mode = if gid == 0 { 0o700 } else { 0o710 };
        ensure!(
            metadata.gid() == gid && metadata.mode() & 0o7777 == mode,
            "unsafe enrollment parent"
        );
        macos::path_acl(parent, Some(self.os_uuid), true)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn boot_service(&self) -> String {
        format!("parcela-agent-{}.service", self.uid)
    }

    pub fn home(&self) -> Result<PathBuf> {
        let user = local_user(&self.login)?;
        ensure!(
            user.uid == self.uid && user.gid == self.gid,
            "account identity changed; administrator re-enrollment required"
        );
        #[cfg(target_os = "macos")]
        ensure!(
            user.os_uuid == self.os_uuid,
            "local account UUID changed; disable and re-enroll explicitly"
        );
        Ok(user.home)
    }

    /// The protected parent grants Linux supplementary-group or macOS
    /// GeneratedUID access. A recycled numeric UID alone grants neither.
    pub fn proof(&self) -> Result<String> {
        // SAFETY: geteuid takes no arguments and cannot fail.
        ensure!(
            unsafe { libc::geteuid() } == self.uid,
            "enrollment belongs to another account"
        );
        let token = self
            .read_proof()
            .context("cannot read enrollment proof; sign in again after enrollment")?;
        self.verify(&token)?;
        Ok(token)
    }

    pub(super) fn read_proof(&self) -> Result<String> {
        let path = self.proof_file();
        #[cfg(target_os = "macos")]
        let mut file = {
            self.verify_container(&self.directory(), 0)?;
            let f = open_admin_file(&path)?;
            macos::file_acl(&f, Some(self.os_uuid), false)?;
            let meta = f.metadata()?;
            ensure!(
                meta.mode() & 0o7777 == 0o400 && meta.gid() == 0 && meta.len() == 64,
                "invalid proof permissions or length"
            );
            f
        };
        #[cfg(not(target_os = "macos"))]
        let mut file = admin_file(&path)?;
        #[cfg(not(target_os = "macos"))]
        let metadata = file.metadata()?;
        #[cfg(not(target_os = "macos"))]
        ensure!(
            metadata.mode() & 0o7777 == 0o440
                && metadata.gid() == self.proof_gid
                && metadata.len() == 64,
            "invalid proof permissions or length"
        );
        let mut secret = String::new();
        file.read_to_string(&mut secret)?;
        Ok(secret)
    }

    pub fn verify(&self, proof: &str) -> Result<()> {
        ensure!(self.enabled, "account_disabled");
        ensure!(
            proof.len() == 64 && digest(proof.as_bytes()) == self.proof_sha256,
            "invalid enrollment proof"
        );
        self.home()?;
        #[cfg(target_os = "macos")]
        return Ok(());
        #[cfg(not(target_os = "macos"))]
        require_group(&self.proof_group(), self.proof_gid, &self.login)
            .context("account membership changed; administrator re-enrollment required")
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn proof_group(id: Uuid) -> String {
    format!("parcela-{}", &id.simple().to_string()[..20])
}

pub(super) fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct User {
    pub uid: u32,
    pub gid: u32,
    pub home: PathBuf,
    pub shell: String,
    #[cfg(target_os = "macos")]
    pub os_uuid: Uuid,
}

#[cfg(not(target_os = "macos"))]
pub(super) fn local_user(login: &str) -> Result<User> {
    parse_user(&read_admin(Path::new("/etc/passwd"))?, login)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn parse_user(passwd: &str, login: &str) -> Result<User> {
    let mut users = passwd
        .lines()
        .map(|line| line.split(':'))
        .filter(|row| row.clone().next() == Some(login));
    let fields: Vec<_> = users
        .next()
        .with_context(|| format!("local account {login:?} missing"))?
        .collect();
    ensure!(
        fields.len() == 7 && users.next().is_none(),
        "ambiguous local account {login:?}"
    );
    let user = User {
        uid: fields[2].parse()?,
        gid: fields[3].parse()?,
        home: PathBuf::from(fields[5]),
        shell: fields[6].into(),
    };
    ensure!(user.uid != 0 && user.gid != 0 && user.home.is_absolute()
        && passwd.lines().filter(|line| line.split(':').nth(2).and_then(|s| s.parse().ok()) == Some(user.uid)).count() == 1,
        "unsafe or duplicate uid for {login:?}");
    Ok(user)
}

#[cfg(not(target_os = "macos"))]
fn require_group(name: &str, gid: u32, login: &str) -> Result<()> {
    let group = read_admin(Path::new("/etc/group"))?;
    let passwd = read_admin(Path::new("/etc/passwd"))?;
    check_group(&group, &passwd, name, gid, login)
}

#[cfg(not(target_os = "macos"))]
fn check_group(group: &str, passwd: &str, name: &str, gid: u32, login: &str) -> Result<()> {
    let mut entries = group
        .lines()
        .map(|line| line.split(':').collect::<Vec<_>>())
        .filter(|f| f.first() == Some(&name) || f.get(2).and_then(|s| s.parse().ok()) == Some(gid));
    let fields = entries.next().context("enrollment group missing")?;
    ensure!(
        entries.next().is_none()
            && fields.len() == 4
            && fields[0] == name
            && fields[2].parse::<u32>()? == gid
            && fields[3] == login
            && !passwd
                .lines()
                .any(|line| line.split(':').nth(3).and_then(|s| s.parse().ok()) == Some(gid)),
        "non-exclusive enrollment group"
    );
    Ok(())
}

/// Reject every untrusted ancestor before descending. Never canonicalize a
/// user-supplied link as root. The remaining race is with the administrator.
pub(crate) fn admin_directory(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "expected absolute path");
    let mut dir = PathBuf::new();
    for component in path.components() {
        ensure!(
            matches!(component, Component::RootDir | Component::Normal(_)),
            "invalid administrator path"
        );
        dir.push(component);
        let m = fs::symlink_metadata(&dir).with_context(|| format!("inspect {}", dir.display()))?;
        ensure!(
            m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0,
            "expected a protected, root-owned directory at {}",
            dir.display()
        );
        #[cfg(target_os = "macos")]
        check_admin_acl(&dir)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn check_admin_acl(path: &Path) -> Result<()> {
    let parent = path.parent();
    let enrollment = [
        Path::new(RUNTIME).to_owned(),
        Path::new(APPROVALS).to_owned(),
        Path::new(STATE).join("accounts"),
    ]
    .iter()
    .any(|base| Some(base.as_path()) == parent)
        && path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| Uuid::parse_str(s).is_ok());
    macos::path_acl(path, None, enrollment)
}

pub(crate) fn admin_file(path: &Path) -> Result<File> {
    let file = open_admin_file(path)?;
    #[cfg(target_os = "macos")]
    macos::file_acl(&file, None, false)?;
    Ok(file)
}

fn open_admin_file(path: &Path) -> Result<File> {
    admin_directory(path.parent().context("invalid administrator path")?)?;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    let m = file.metadata()?;
    ensure!(
        m.is_file() && m.nlink() == 1 && m.uid() == 0 && m.mode() & 0o6022 == 0,
        "expected a protected, root-owned file at {}",
        path.display()
    );
    Ok(file)
}

/// Compare the open administrator-owned file with the kernel's reference to
/// this process. A shadow copy, hard link, or process left behind by an
/// upgrade cannot act on behalf of the installed executable.
pub fn require_installed_executable() -> Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let path = Path::new(EXECUTABLE);
        ensure!(
            super::install::invocation()? == path,
            "run the installed {EXECUTABLE}"
        );
        running_file(path)?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    anyhow::bail!("no verified native installation for this platform")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn running_file(path: &Path) -> Result<File> {
    let source =
        admin_file(path).context("stage the executable under a protected root-owned path")?;
    let m = source.metadata()?;
    #[cfg(target_os = "linux")]
    let same = {
        let executable = fs::metadata("/proc/self/exe")?;
        executable.dev() == m.dev() && executable.ino() == m.ino()
    };
    #[cfg(target_os = "macos")]
    let same = macos::same_image(&source);
    ensure!(
        same && m.mode() & 0o100 != 0,
        "running executable differs from administrator-owned artifact"
    );
    Ok(source)
}

pub(super) fn read_admin(path: &Path) -> Result<String> {
    let file = admin_file(path)?;
    let mut text = String::new();
    file.take(1_048_577).read_to_string(&mut text)?;
    ensure!(text.len() <= 1_048_576, "{} exceeds 1 MiB", path.display());
    Ok(text)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[cfg(not(target_os = "macos"))]
    const PASSWD: &str =
        "alice:x:1001:1001::/home/alice:/bin/sh\nbob:x:1002:1002::/home/bob:/bin/sh\n";
    #[cfg(not(target_os = "macos"))]
    const GROUP: &str = "parcela-123:x:990:alice\n";

    pub(crate) fn fixture() -> Machine {
        Machine {
            schema: 1,
            id: Uuid::new_v4(),
            revision: 1,
            edge_uid: 980,
            issuer_uid: 981,
            #[cfg(target_os = "macos")]
            service_ids: ServiceIds::new(),
            local: Local::default(),
            backend: Backend::default(),
            lan: None,
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            tailnet: None,
            accounts: vec![Account {
                fixture_state: None,
                id: Uuid::new_v4(),
                alias: "alice".into(),
                login: "alice".into(),
                uid: 1001,
                gid: 1001,
                enabled: true,
                streams: 32,
                max_runs: 10,
                max_names: 64,
                #[cfg(not(target_os = "macos"))]
                proof_gid: 990,
                #[cfg(target_os = "macos")]
                os_uuid: Uuid::new_v4(),
                allow_lan: false,
                headless: false,
                proof_sha256: digest(&[0; 64]),
            }],
        }
    }

    #[test]
    fn machine_schema_rejects_duplicate_authority_and_unreleased_integrations() {
        let mut machine = fixture();
        let text = serde_json::to_string_pretty(&machine).unwrap();
        assert_eq!(Machine::parse(&text).unwrap(), machine);
        for bad in ["allow", "remote_dashboard", "tailnet", "command", "address"] {
            let text = text.replacen('{', &format!("{{\"{bad}\":true,"), 1);
            assert!(Machine::parse(&text).is_err());
        }
        machine.accounts.push(machine.accounts[0].clone());
        assert!(machine.validate().is_err());
        machine.accounts.pop();
        machine.accounts[0].uid = machine.edge_uid;
        assert!(machine.validate().is_err());
        machine.accounts[0].enabled = false;
        assert!(machine.account(machine.edge_uid).is_err());
        assert!(machine.accounts[0].verify("anything").is_err());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn group_membership_is_more_than_a_uid_and_name() {
        assert_eq!(parse_user(PASSWD, "alice").unwrap().uid, 1001);
        assert!(parse_user(&PASSWD.replace("1002:1002", "1001:1002"), "alice").is_err());
        assert!(check_group(GROUP, PASSWD, "parcela-123", 990, "alice").is_ok());
        for group in [
            GROUP.replace("alice", ""),
            GROUP.replace("alice", "bob"),
            GROUP.replace("alice", "alice,bob"),
            format!("{GROUP}other:x:990:\n"),
        ] {
            assert!(check_group(&group, PASSWD, "parcela-123", 990, "alice").is_err());
        }
        assert!(
            check_group(
                GROUP,
                &PASSWD.replace(":1002::", ":990::"),
                "parcela-123",
                990,
                "alice"
            )
            .is_err()
        );
    }

    #[test]
    fn protected_paths_and_ports_fail_closed() {
        assert!(admin_directory(Path::new("relative")).is_err());
        assert!(admin_directory(Path::new("/etc/../etc")).is_err());
        assert!(admin_file(Path::new("/tmp/anything")).is_err());
        for port in [0, 80, 1023] {
            assert!(validate_ports(port, Backend::default()).is_err());
        }
        for port in [443, 1443, 20_000, 29_999, 30_000] {
            assert!(validate_ports(port, Backend::default()).is_ok());
        }
    }
}
