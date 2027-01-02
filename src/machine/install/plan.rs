//! Compute the same typed change for command-line and declarative requests.
//! Omission never disables a login, changes an alias or reassigns a UID.
use super::{
    Install,
    platform::identities::{Identities, Roles},
};
use crate::machine::policy::*;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

#[cfg(all(target_os = "linux", feature = "native-tailnet"))]
mod tailnet;

#[cfg(all(
    test,
    target_os = "linux",
    target_arch = "x86_64",
    feature = "native-lan",
    feature = "native-review"
))]
mod policy_schema;

/// Administrator-owned YAML input to parcela install --policy. The installer generates machine.yaml.
/// This schema covers the Linux x86-64 candidate with native-lan and native-review.
/// Use install --plan to check build support, protected paths, identities, quotas and existing state.
/// The edge verifies live network and TLS prerequisites separately.
/// Access permissions alone never publish an app.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(title = "Parcela installation policy v1"))]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Policy format version. Required on every request.
    #[cfg_attr(test, schemars(extend("const" = 1)))]
    schema: u32,
    /// Local HTTPS listener. Omit to retain the current port. New installations use 1443.
    local: Option<LocalSettings>,
    /// Linux native-lan requires a private IPv4 link, Avahi and an unprivileged HTTPS port.
    /// Omit to keep the link. Use false to disable LAN. Changing or removing the link clears
    /// prior account permissions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lan: Option<LanSetting>,
    /// Linux native-tailnet requires a separately enrolled device. An object replaces all grants.
    /// Omit to keep eligible grants. Use false to withdraw access while retaining enrollment.
    /// Null is invalid.
    #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
    #[cfg_attr(test, schemars(with = "tailnet::Setting"))]
    #[serde(
        default,
        deserialize_with = "tailnet::setting",
        skip_serializing_if = "Option::is_none"
    )]
    tailnet: Option<tailnet::Setting>,
    /// Inclusive app port range. Omit to retain the current range. New installations use 20000–29999.
    backend: Option<Backend>,
    /// Select each OS login at most once. Omitted accounts stay enrolled.
    /// A fresh installation requires at least one account.
    #[serde(default)]
    accounts: Vec<Selection>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[cfg_attr(test, schemars(rename = "Account"))]
#[serde(deny_unknown_fields)]
struct Selection {
    /// Permit LAN sharing on the configured link with Linux native-lan. Defaults to false
    /// for new enrollments. Omit to retain permission on an unchanged link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    allow_lan: Option<bool>,
    /// Start the agent at boot with Linux native-headless. False restores on-demand startup,
    /// the default for new enrollments. Omit to keep the current choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    headless: Option<bool>,
    /// Existing local OS login. The installer rejects reserved accounts.
    #[cfg_attr(test, schemars(regex(pattern = "^[A-Za-z0-9_.][A-Za-z0-9_.-]{0,31}$")))]
    login: String,
    /// Optional assertion of the login's numeric user ID.
    #[cfg_attr(test, schemars(range(min = 1, max = u32::MAX)))]
    uid: Option<u32>,
    /// Unique immutable DNS label. Defaults to the login for new enrollments.
    #[cfg_attr(
        test,
        schemars(regex(pattern = "^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$"))
    )]
    alias: Option<String>,
    /// False disables an existing enrollment and withdraws its permissions.
    /// A disabled account requires explicit re-enrollment.
    enabled: Option<bool>,
    /// Concurrent stream limit. Omit to keep the current limit, initially 128.
    #[cfg_attr(test, schemars(range(min = 1, max = 4096)))]
    streams: Option<usize>,
    /// Concurrent run limit. Omit to keep the current limit, initially 64.
    #[cfg_attr(test, schemars(range(min = 1, max = MAX_RUNS)))]
    max_runs: Option<usize>,
    /// Reserved name limit. Omit to keep the current limit, initially 2048.
    #[cfg_attr(test, schemars(range(min = 1, max = MAX_NAMES)))]
    max_names: Option<usize>,
    /// Replace a previously disabled enrollment with a fresh identity and private state.
    #[serde(default)]
    reenroll: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(untagged)]
enum LanSetting {
    Network(crate::ingress::lan::Network),
    Off(#[cfg_attr(test, schemars(extend("const" = false)))] bool),
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema), schemars(rename = "Local"))]
#[serde(deny_unknown_fields)]
struct LocalSettings {
    /// HTTPS on both 127.0.0.1 and ::1. Use 443 or an unprivileged port.
    #[cfg_attr(test, schemars(extend("anyOf" = [{"const": 443}, {"minimum": 1024}], "maximum" = 65535)))]
    port: u16,
    /// Also answer on loopback TCP 443, so local addresses need no port. Omit to keep the existing choice.
    #[serde(
        default,
        alias = "dashboard_443",
        skip_serializing_if = "Option::is_none"
    )]
    https_443: Option<bool>,
}

impl Request {
    pub fn from_args(opts: &Install, current: Option<&Machine>) -> Result<Self> {
        let selecting = !opts.account.is_empty() || !opts.reenroll.is_empty();
        let quotas = opts.streams.is_some() || opts.max_runs.is_some() || opts.max_names.is_some();
        if let Some(path) = &opts.policy {
            ensure!(
                !selecting
                    && !quotas
                    && opts.disable.is_empty()
                    && opts.port.is_none()
                    && opts.https_443.is_none()
                    && opts.backend_first.is_none()
                    && opts.backend_last.is_none(),
                "use --policy on its own"
            );
            let options = serde_saphyr::options! {
                alias_limits: serde_saphyr::alias_limits! { max_total_replayed_events: 0 },
            };
            // A malformed operator document might contain a misplaced secret.
            // Parser diagnostics can include the full source line.
            let request: Self = serde_saphyr::from_str_with_options(&read_admin(path)?, options)
                .map_err(|_| anyhow::anyhow!("invalid administrator policy"))?;
            ensure!(request.schema == 1, "expected machine policy schema 1");
            return Ok(request);
        }
        ensure!(selecting || !quotas, "select an account for quota changes");
        let mut request = Self {
            schema: 1,
            local: (opts.port.is_some() || opts.https_443.is_some()).then(|| LocalSettings {
                port: opts
                    .port
                    .unwrap_or_else(|| current.map(|m| m.local).unwrap_or_default().port),
                https_443: opts.https_443,
            }),
            ..Self::default()
        };
        if opts.backend_first.is_some() || opts.backend_last.is_some() {
            let previous = current.map(|m| m.backend).unwrap_or_default();
            request.backend = Some(Backend {
                first: opts.backend_first.unwrap_or(previous.first),
                last: opts.backend_last.unwrap_or(previous.last),
            });
        }
        for (items, reenroll) in [(&opts.account, false), (&opts.reenroll, true)] {
            for item in items {
                let (login, alias) = item
                    .split_once('=')
                    .map_or((item.as_str(), None), |(login, alias)| {
                        (login, Some(alias.to_owned()))
                    });
                request.accounts.push(Selection {
                    login: login.to_owned(),
                    alias,
                    streams: opts.streams,
                    max_runs: opts.max_runs,
                    max_names: opts.max_names,
                    reenroll,
                    ..Selection::default()
                });
            }
        }
        for login in &opts.disable {
            request.accounts.push(Selection {
                login: login.clone(),
                enabled: Some(false),
                ..Selection::default()
            });
        }
        Ok(request)
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    pub(super) fn review(&self) -> Option<&super::review::Selection> {
        self.tailnet.as_ref()?.review()
    }

    pub fn empty(&self) -> bool {
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        if self.tailnet.is_some() {
            return false;
        }
        self.local.is_none()
            && self.lan.is_none()
            && self.backend.is_none()
            && self.accounts.is_empty()
    }

    pub fn apply(
        &self,
        roles: Roles,
        ids: &mut Identities,
        current: Option<&Machine>,
    ) -> Result<(Machine, BTreeMap<Uuid, String>)> {
        let mut machine = current.cloned().unwrap_or_else(|| Machine {
            schema: 1,
            id: Uuid::new_v4(),
            revision: 1,
            edge_uid: roles.edge,
            issuer_uid: roles.issuer,
            #[cfg(target_os = "macos")]
            service_ids: roles.principals,
            local: Local::default(),
            backend: Backend::default(),
            lan: None,
            #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
            tailnet: None,
            accounts: Vec::new(),
        });
        if let Some(local) = self.local {
            machine.local.port = local.port;
            if let Some(enabled) = local.https_443 {
                machine.local.https_443 = enabled;
            }
        }
        machine.backend = self.backend.unwrap_or(machine.backend);
        match &self.lan {
            Some(LanSetting::Network(network)) if machine.lan.as_ref() != Some(network) => {
                // Changing the network cannot carry over old approvals.
                for a in &mut machine.accounts {
                    a.allow_lan = false;
                }
                machine.lan = Some(network.clone());
            }
            Some(LanSetting::Network(_)) => {}
            Some(LanSetting::Off(enabled)) => {
                ensure!(
                    !enabled,
                    "lan requires an explicit interface, address and prefix"
                );
                machine.lan = None;
                for a in &mut machine.accounts {
                    a.allow_lan = false;
                }
            }
            None => {}
        }
        let mut proofs = BTreeMap::new();
        let mut selected = HashSet::new();
        for selection in &self.accounts {
            let name = &selection.login;
            validate_login(name)?;
            ensure!(
                selected.insert(name),
                "duplicate account selection for {name}"
            );
            if selection.enabled == Some(false) {
                ensure!(!selection.reenroll, "cannot disable and re-enroll {name}");
                let a = machine
                    .accounts
                    .iter_mut()
                    .find(|a| a.login == *name)
                    .with_context(|| format!("no enrollment for {name}"))?;
                ensure!(
                    selection.uid.is_none_or(|uid| uid == a.uid)
                        && selection
                            .alias
                            .as_ref()
                            .is_none_or(|alias| alias == &a.alias),
                    "account identity mismatch for {name}"
                );
                ensure!(
                    selection.allow_lan != Some(true),
                    "cannot permit sharing for a disabled account"
                );
                ensure!(
                    selection.headless != Some(true),
                    "cannot start a disabled account at boot"
                );
                a.enabled = false;
                a.headless = false;
                a.allow_lan = false;
                continue;
            }
            let user = ids.user(name)?;
            ensure!(
                selection.uid.is_none_or(|uid| uid == user.uid),
                "uid does not match {name}"
            );
            let existing = machine
                .accounts
                .iter()
                .position(|a| a.login == *name || a.uid == user.uid);
            let account = if let Some(index) = existing.filter(|_| !selection.reenroll) {
                let a = &mut machine.accounts[index];
                ensure!(
                    a.enabled && a.uid == user.uid && a.gid == user.gid && a.login == *name,
                    "account identity mismatch for {name}; disable and explicitly re-enroll"
                );
                #[cfg(target_os = "macos")]
                ensure!(
                    a.os_uuid == user.os_uuid,
                    "local account UUID changed for {name}; disable and explicitly re-enroll"
                );
                ensure!(
                    selection
                        .alias
                        .as_ref()
                        .is_none_or(|alias| alias == &a.alias),
                    "account alias is immutable for {name}"
                );
                a
            } else {
                if selection.reenroll {
                    let previous = existing.context("no previous enrollment to replace")?;
                    ensure!(
                        !machine.accounts[previous].enabled,
                        "disable the previous enrollment first"
                    );
                    machine.accounts.remove(previous);
                }
                let id = Uuid::new_v4();
                let proof = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
                machine.accounts.push(Account {
                    #[cfg(test)]
                    fixture_state: None,
                    id,
                    alias: selection.alias.clone().unwrap_or_else(|| name.clone()),
                    login: name.clone(),
                    uid: user.uid,
                    gid: user.gid,
                    enabled: true,
                    streams: 128,
                    max_runs: 64,
                    max_names: 2048,
                    #[cfg(target_os = "linux")]
                    proof_gid: ids.available_id()?,
                    #[cfg(target_os = "macos")]
                    os_uuid: user.os_uuid,
                    allow_lan: false,
                    headless: false,
                    proof_sha256: digest(proof.as_bytes()),
                });
                proofs.insert(id, proof);
                machine.accounts.last_mut().unwrap()
            };
            account.allow_lan = selection.allow_lan.unwrap_or(account.allow_lan);
            account.headless = selection.headless.unwrap_or(account.headless);
            account.streams = selection.streams.unwrap_or(account.streams);
            account.max_runs = selection.max_runs.unwrap_or(account.max_runs);
            account.max_names = selection.max_names.unwrap_or(account.max_names);
        }
        ensure!(
            !machine.accounts.is_empty(),
            "fresh installation requires --account LOGIN"
        );
        #[cfg(all(target_os = "linux", feature = "native-tailnet"))]
        tailnet::apply(&mut machine, self.tailnet.as_ref(), ids)?;
        if current.is_some_and(|old| old != &machine) {
            machine.revision = machine
                .revision
                .checked_add(1)
                .context("machine revision exhausted")?;
        }
        machine.validate()?;
        Ok((machine, proofs))
    }
}

#[cfg(test)]
#[test]
fn dashboard_listener_is_an_explicit_independent_choice() -> Result<()> {
    use clap::Parser;

    #[derive(Parser)]
    struct Args {
        #[command(flatten)]
        install: Install,
    }

    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../../../specs/schema/policy-v1.json"))?;
    let generated = serde_json::to_value(schemars::schema_for!(Request))?;
    assert_eq!(generated["$defs"]["Local"], schema["$defs"]["Local"]);
    let previous: Local = serde_json::from_str(r#"{"port":32443}"#)?;
    assert_eq!(serde_json::to_string(&previous)?, r#"{"port":32443}"#);
    let mut machine = crate::machine::policy::tests::fixture();
    machine.local = previous;
    for enabled in [true, false] {
        let args = Args::try_parse_from(["install", "--https-443", &enabled.to_string()])?;
        let request = Request::from_args(&args.install, Some(&machine))?;
        let local = request.local.unwrap();
        assert_eq!(local.port, 32443);
        assert_eq!(local.https_443, Some(enabled));
        let yaml = format!("schema: 1\nlocal: {{ port: 32443, https_443: {enabled} }}\n");
        assert_eq!(serde_saphyr::from_str::<Request>(&yaml)?, request);
        machine.local.https_443 = enabled;
        let keep = Args::try_parse_from(["install", "--port", "1443"])?;
        let keep = Request::from_args(&keep.install, Some(&machine))?;
        assert_eq!(keep.local.unwrap().https_443, None);
    }
    assert!(Args::try_parse_from(["install", "--https-443"]).is_err());
    Ok(())
}

#[cfg(all(test, not(all(target_os = "linux", feature = "native-tailnet"))))]
#[test]
fn policy_rejects_device_settings_without_a_transport() {
    let policy = "schema: 1\naccounts: [{ login: alice }]\n";
    serde_saphyr::from_str::<Request>(policy).unwrap();
    for setting in ["false", "null", "{}", "{ apps: {} }"] {
        let yaml = format!("{policy}tailnet: {setting}\n");
        let err = serde_saphyr::from_str::<Request>(&yaml).unwrap_err();
        assert!(err.to_string().contains("tailnet"), "{err}");
    }
}
