//! Restrict this first implementation to local, unambiguous Linux accounts.
//! Never infer authority from an existing login that resembles a service.
use super::{command, policy::*};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path};
use uuid::Uuid;

pub type Action = String;

pub const EDGE: &str = "parcela-edge";
pub const ISSUER: &str = "parcela-issuer";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Roles {
    pub owner: Uuid,
    pub edge: u32,
    pub issuer: u32,
}

pub struct Identities {
    pub passwd: String,
    pub groups: String,
    reserved: HashSet<u32>,
}

impl Identities {
    pub fn load() -> Result<Self> {
        Ok(Self::new(
            read_admin(Path::new("/etc/passwd"))?,
            read_admin(Path::new("/etc/group"))?,
        ))
    }

    pub fn new(passwd: String, groups: String) -> Self {
        let mut reserved = HashSet::new();
        for line in passwd.lines() {
            reserved.extend(
                line.split(':')
                    .skip(2)
                    .take(2)
                    .filter_map(|s| s.parse::<u32>().ok()),
            );
        }
        for line in groups.lines() {
            reserved.extend(line.split(':').nth(2).and_then(|s| s.parse::<u32>().ok()));
        }
        Self {
            passwd,
            groups,
            reserved,
        }
    }

    pub fn reserve(&mut self, ids: impl IntoIterator<Item = u32>) {
        self.reserved.extend(ids);
    }

    pub fn available_id(&mut self) -> Result<u32> {
        (201..=999)
            .rev()
            .find(|id| self.reserved.insert(*id))
            .context("no free system UID/GID for a dedicated Parcela identity")
    }

    pub fn roles(&mut self) -> Result<Roles> {
        for name in [EDGE, ISSUER] {
            ensure!(
                !named(&self.passwd, name) && !named(&self.groups, name),
                "existing {name} is not owned by this installation"
            );
        }
        Ok(Roles {
            owner: Uuid::new_v4(),
            edge: self.available_id()?,
            issuer: self.available_id()?,
        })
    }

    pub fn user(&self, login: &str) -> Result<User> {
        validate_login(login)?;
        parse_user(&self.passwd, login)
    }

    fn primary(&self, gid: u32, except: &str) -> bool {
        self.passwd.lines().any(|line| {
            let mut f = line.split(':');
            f.next() != Some(except) && f.nth(2).and_then(|s| s.parse().ok()) == Some(gid)
        })
    }

    fn group(&self, name: &str, gid: u32) -> Result<Option<&str>> {
        let mut matching = self
            .groups
            .lines()
            .map(|line| line.split(':').collect::<Vec<_>>())
            .filter(|f| {
                f.first() == Some(&name) || f.get(2).and_then(|s| s.parse().ok()) == Some(gid)
            });
        let Some(entry) = matching.next() else {
            return Ok(None);
        };
        ensure!(
            matching.next().is_none()
                && entry.len() == 4
                && entry[0] == name
                && entry[2].parse::<u32>()? == gid,
            "conflicting group for {name}"
        );
        Ok(Some(entry[3]))
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
    pub(in crate::machine::install) fn review_uid(&self) -> Result<u32> {
        let name = "parcela-review";
        let user = parse_user(&self.passwd, name)?;
        let uid = user.uid;
        ensure!(
            (1..=999).contains(&uid)
                && uid == user.gid
                && user.home == Path::new("/nonexistent")
                && matches!(
                    user.shell.as_str(),
                    "/usr/sbin/nologin" | "/usr/bin/nologin" | "/sbin/nologin"
                )
                && !self.primary(uid, name)
                && self.group(name, uid)? == Some("")
                && !self.groups.lines().any(|line| line
                    .split(':')
                    .nth(3)
                    .is_some_and(|members| members.split(',').any(|member| member == name))),
            "parcela-review requires an exclusive system UID and GID, no login or supplementary groups"
        );
        Ok(uid)
    }

    /// Emit only absent, pre-authorized identities. A partial creation may be
    /// retried while the private installation journal still names this owner.
    pub fn prepare(
        &self,
        roles: Roles,
        machine: Option<&Machine>,
        new_roles: bool,
        new_proofs: &std::collections::BTreeMap<Uuid, String>,
    ) -> Result<Vec<String>> {
        let mut lines = Vec::new();
        for (name, uid) in [(EDGE, roles.edge), (ISSUER, roles.issuer)] {
            let stamp = format!("Parcela {name} {}", roles.owner);
            let group = self.group(name, uid)?;
            ensure!(
                !self.primary(uid, name)
                    && group.is_none_or(str::is_empty)
                    && !self.groups.lines().any(|line| line
                        .split(':')
                        .nth(3)
                        .is_some_and(|members| members.split(',').any(|m| m == name))),
                "{name} must have an exclusive primary group and no supplementary groups"
            );
            if named(&self.passwd, name) {
                let user = parse_user(&self.passwd, name)?;
                ensure!(
                    user.uid == uid
                        && user.gid == uid
                        && user.home == Path::new("/nonexistent")
                        && matches!(
                            user.shell.as_str(),
                            "/usr/sbin/nologin" | "/usr/bin/nologin" | "/sbin/nologin"
                        )
                        && self
                            .passwd
                            .lines()
                            .any(|line| line.split(':').next() == Some(name)
                                && line.split(':').nth(4) == Some(&stamp))
                        && group == Some(""),
                    "service identity {name} has changed"
                );
            } else {
                ensure!(
                    new_roles
                        && !self.passwd.lines().any(|line| line
                            .split(':')
                            .nth(2)
                            .and_then(|s| s.parse().ok())
                            == Some(uid)),
                    "service identity {name} is missing or its UID was reassigned"
                );
                lines.push(format!("u {name} {uid} \"{stamp}\" /nonexistent -"));
            }
        }
        if let Some(machine) = machine {
            #[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "native-review"))]
            if let Some(review) = machine.review() {
                ensure!(
                    self.review_uid()? == review.uid,
                    "review service identity changed"
                );
            }
            for account in machine.accounts.iter().filter(|a| a.enabled) {
                let user = self.user(&account.login)?;
                ensure!(
                    user.uid == account.uid && user.gid == account.gid,
                    "login changed for {}; disable and re-enroll explicitly",
                    account.login
                );
                let name = account.proof_group();
                ensure!(
                    !self.primary(account.proof_gid, ""),
                    "enrollment group {name} is a primary group"
                );
                let members = self.group(&name, account.proof_gid)?;
                if members == Some(&account.login) {
                    continue;
                }
                ensure!(
                    new_proofs.contains_key(&account.id) && members.is_none_or(str::is_empty),
                    "membership changed for {}; disable and re-enroll explicitly",
                    account.login
                );
                if members.is_none() {
                    lines.push(format!("g {name} {}", account.proof_gid));
                }
                lines.push(format!("m {} {name}", account.login));
            }
        }
        Ok(lines)
    }

    /// Check the entire removal set before stopping jobs, changing policy or
    /// retiring the first enrollment. Re-read the live groups at deletion too.
    pub fn check_retirements(&self, previous: &Machine, next: Option<&Machine>) -> Result<()> {
        for account in previous.accounts.iter().filter(|a| a.enabled) {
            if !next.is_some_and(|machine| {
                machine
                    .accounts
                    .iter()
                    .any(|a| a.enabled && a.id == account.id)
            }) {
                self.releasable_group(account)?;
            }
        }
        Ok(())
    }

    fn releasable_group(&self, account: &Account) -> Result<Option<String>> {
        let name = account.proof_group();
        let members = self.group(&name, account.proof_gid)?;
        ensure!(
            members.is_none_or(|m| m.is_empty() || m == account.login)
                && !self.primary(account.proof_gid, ""),
            "refusing to remove a reassigned enrollment group {name}"
        );
        Ok(members.map(|_| name))
    }

    pub fn release_group(&self, account: &Account) -> Result<()> {
        if let Some(name) = self.releasable_group(account)? {
            command("groupdel", &[&name])?;
        }
        Ok(())
    }
}

fn named(text: &str, name: &str) -> bool {
    text.lines()
        .any(|line| line.split(':').next() == Some(name))
}

pub fn provision(lines: &[String]) -> Result<()> {
    if !lines.is_empty() {
        let mut args = vec!["--inline"];
        args.extend(lines.iter().map(String::as_str));
        command("systemd-sysusers", &args)?;
    }
    Ok(())
}
