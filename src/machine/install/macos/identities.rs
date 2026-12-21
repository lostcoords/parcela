//! Create only new, complete local service records. The private installation
//! journal reserves their four GeneratedUIDs before the first directory write.
use crate::machine::policy::{self, Machine, ServiceIds, User, macos::decode};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    ffi::{CString, c_char},
};
use uuid::Uuid;

pub const EDGE: &str = "_parcela_edge";
pub const ISSUER: &str = "_parcela_issuer";

unsafe extern "C" {
    fn parcela_local_identities() -> *mut c_char;
    fn parcela_create_role(name: *const c_char, guid: *const c_char, id: u32, group: i32) -> i32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Roles {
    pub owner: Uuid,
    pub edge: u32,
    pub issuer: u32,
    pub principals: ServiceIds,
}

#[derive(Deserialize)]
struct Record {
    #[serde(rename = "RecordName")]
    names: Vec<String>,
    #[serde(rename = "GeneratedUID")]
    guid: [Uuid; 1],
    #[serde(rename = "PrimaryGroupID")]
    gid: [String; 1],
    #[serde(rename = "UniqueID")]
    uid: Option<[String; 1]>,
    #[serde(rename = "NFSHomeDirectory")]
    home: Option<[String; 1]>,
    #[serde(rename = "UserShell")]
    shell: Option<[String; 1]>,
    #[serde(default, rename = "AuthenticationAuthority")]
    auth: Vec<String>,
    #[serde(default, rename = "AccountDisabled")]
    disabled: bool,
    #[serde(default, rename = "IsHidden")]
    hidden: Vec<String>,
    #[serde(default, rename = "GroupMembership")]
    members: Vec<String>,
    #[serde(default, rename = "GroupMembers")]
    member_ids: Vec<String>,
    #[serde(default, rename = "NestedGroups")]
    groups: Vec<String>,
}

impl Record {
    fn named(&self, name: &str) -> bool {
        self.names.iter().any(|n| n.eq_ignore_ascii_case(name))
    }

    fn matches(&self, action: &Action) -> bool {
        let number = action.id.to_string();
        self.names == [action.name]
            && self.guid == [action.guid]
            && self.gid[0] == number
            && if action.group {
                self.uid.is_none()
                    && self.members.is_empty()
                    && self.member_ids.is_empty()
                    && self.groups.is_empty()
            } else {
                self.uid.as_ref().is_some_and(|id| id[0] == number)
                    && self.home.as_ref().is_some_and(|v| v[0] == "/var/empty")
                    && self
                        .shell
                        .as_ref()
                        .is_some_and(|v| v[0] == "/usr/bin/false")
                    && self.hidden == ["1"]
                    && (self.auth == [";DisabledUser;"] || (self.auth.is_empty() && self.disabled))
            }
    }
}

pub struct Action {
    name: &'static str,
    id: u32,
    guid: Uuid,
    group: bool,
}

pub struct Identities {
    rows: Vec<Record>,
    reserved: HashSet<u32>,
}

impl Identities {
    pub fn load() -> Result<Self> {
        // SAFETY: the SDK adapter returns an owned JSON buffer consumed by decode.
        let rows: Vec<Record> = unsafe { decode(parcela_local_identities()) }?;
        ensure!(!rows.is_empty(), "empty local identity database");
        let mut reserved = HashSet::new();
        for row in &rows {
            for number in row.gid.iter().chain(row.uid.iter().flatten()) {
                // System records such as nobody use -2.
                if let Ok(id) = u32::try_from(number.parse::<i64>()?) {
                    reserved.insert(id);
                }
            }
        }
        Ok(Self { rows, reserved })
    }

    fn available_id(&mut self) -> Result<u32> {
        (201..=499)
            .rev()
            .find(|id| self.reserved.insert(*id))
            .context("no free system UID/GID for a dedicated Parcela identity")
    }

    pub fn roles(&mut self) -> Result<Roles> {
        for name in [EDGE, ISSUER] {
            ensure!(
                !self.rows.iter().any(|r| r.named(name)),
                "existing {name} is not owned by this installation"
            );
        }
        Ok(Roles {
            owner: Uuid::new_v4(),
            edge: self.available_id()?,
            issuer: self.available_id()?,
            principals: ServiceIds::new(),
        })
    }

    pub fn user(&self, login: &str) -> Result<User> {
        policy::macos::local_user(login)
    }

    fn role(
        &self,
        name: &'static str,
        id: u32,
        [user, group]: [Uuid; 2],
        create: bool,
        missing: &mut Vec<Action>,
    ) -> Result<()> {
        ensure!((201..=499).contains(&id), "invalid service UID");
        let number = id.to_string();
        let uuid = user.to_string();
        let group_uuid = group.to_string();
        for row in &self.rows {
            ensure!(
                (row.gid[0] != number || row.named(name))
                    && !row.members.iter().any(|n| n.eq_ignore_ascii_case(name))
                    && !row.member_ids.iter().any(|n| n.eq_ignore_ascii_case(&uuid))
                    && !row
                        .groups
                        .iter()
                        .any(|n| n.eq_ignore_ascii_case(&group_uuid)),
                "service {name} has a shared group or supplementary memberships"
            );
        }
        for (group, guid) in [(true, group), (false, user)] {
            let action = Action {
                name,
                id,
                guid,
                group,
            };
            let mut rows = self.rows.iter().filter(|r| {
                r.guid[0] == guid
                    || r.uid.is_none() == group
                        && (r.named(name) || r.uid.as_ref().unwrap_or(&r.gid)[0] == number)
            });
            if let Some(record) = rows.next() {
                ensure!(
                    record.matches(&action) && rows.next().is_none(),
                    "service identity {name} has changed or is ambiguous"
                );
            } else {
                ensure!(create, "missing service identity {name}");
                missing.push(action);
            }
        }
        Ok(())
    }

    // Darwin can include everyone and localaccounts in a service's kernel
    // group list, along with groups that contain either via NestedGroups.
    // Only follow those two roots. Direct role assignments are checked in role().
    fn accepts_groups(&self, primary: u32, actual: &[u32]) -> bool {
        let groups = self.rows.iter().filter(|r| r.uid.is_none());
        let mut automatic = HashSet::new();
        for row in groups.clone() {
            if matches!(
                (row.gid[0].as_str(), row.guid[0].as_u128()),
                ("12", 0xabcdefab_cdef_abcd_efab_cdef0000000c)
                    | ("61", 0xabcdefab_cdef_abcd_efab_cdef0000003d)
            ) {
                automatic.insert(row.guid[0]);
            }
        }
        loop {
            let before = automatic.len();
            for row in groups.clone() {
                if row
                    .groups
                    .iter()
                    .filter_map(|g| Uuid::parse_str(g).ok())
                    .any(|g| automatic.contains(&g))
                {
                    automatic.insert(row.guid[0]);
                }
            }
            if before == automatic.len() {
                break;
            }
        }
        actual.iter().all(|&gid| {
            if gid == primary {
                return true;
            }
            let mut matches = groups.clone().filter(|r| r.gid[0].parse() == Ok(gid));
            !matches!(gid, 0 | 80)
                && matches
                    .next()
                    .is_some_and(|r| automatic.contains(&r.guid[0]))
                && matches.next().is_none()
        })
    }

    fn service_records(
        &self,
        edge: u32,
        issuer: u32,
        principals: ServiceIds,
        create: bool,
    ) -> Result<Vec<Action>> {
        let mut missing = Vec::new();
        self.role(EDGE, edge, principals.edge, create, &mut missing)?;
        self.role(ISSUER, issuer, principals.issuer, create, &mut missing)?;
        Ok(missing)
    }

    pub fn prepare(
        &self,
        roles: Roles,
        machine: Option<&Machine>,
        create: bool,
        _: &BTreeMap<Uuid, String>,
    ) -> Result<Vec<Action>> {
        let missing = self.service_records(roles.edge, roles.issuer, roles.principals, create)?;
        if missing.is_empty() {
            roles.principals.verify(roles.edge, roles.issuer)?;
        }
        if let Some(machine) = machine {
            ensure!(
                machine.service_ids == roles.principals,
                "service identities changed"
            );
            for account in machine.accounts.iter().filter(|a| a.enabled) {
                account.home()?;
            }
        }
        Ok(missing)
    }
}

/// Re-read the actual local records before either service opens a registry,
/// signer or listener. The kernel's UUID mapping alone cannot detect a shell,
/// login authority or group-membership change on the same local record.
pub(crate) fn verify_roles(machine: &Machine, primary: u32, groups: &[u32]) -> Result<()> {
    use crate::machine::startup::Startup;
    let ids = Identities::load().context(Startup::DIRECTORY)?;
    ids.service_records(
        machine.edge_uid,
        machine.issuer_uid,
        machine.service_ids,
        false,
    )
    .context(Startup::DIRECTORY)?;
    if !ids.accepts_groups(primary, groups) {
        return Err(anyhow::Error::msg(Startup::GROUPS));
    }
    machine
        .service_ids
        .verify(machine.edge_uid, machine.issuer_uid)
        .context(Startup::DIRECTORY)
}

pub fn provision(actions: &[Action]) -> Result<()> {
    for action in actions {
        let name = CString::new(action.name)?;
        let guid = CString::new(action.guid.to_string().to_uppercase())?;
        // SAFETY: both strings are valid for this call. The adapter accepts
        // only the two fixed names, a system ID and real/effective root.
        let result = unsafe {
            parcela_create_role(name.as_ptr(), guid.as_ptr(), action.id, action.group.into())
        };
        ensure!(
            result == 0,
            "could not create local service record {}",
            action.name
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reserved_ids_are_distinct_and_no_record_is_created_during_planning() -> Result<()> {
        let mut ids = Identities::load()?;
        // Existing installations must be inspected with their own receipt.
        if ids.rows.iter().any(|r| r.named(EDGE) || r.named(ISSUER)) {
            assert!(ids.roles().is_err());
            return Ok(());
        }
        let roles = ids.roles()?;
        assert_ne!(roles.edge, roles.issuer);
        let actions = ids.prepare(roles, None, true, &BTreeMap::new())?;
        assert_eq!(actions.len(), 4);
        assert!(actions[0].group && !actions[1].group);
        assert!(ids.prepare(roles, None, false, &BTreeMap::new()).is_err());
        Ok(())
    }

    #[test]
    fn service_groups_follow_only_automatic_membership_chains() -> Result<()> {
        let everyone = "ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000000C";
        let local = "ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000003D";
        let nested = Uuid::new_v4();
        let cycle = Uuid::new_v4();
        let mut ids = Identities {
            rows: serde_json::from_value(json!([
                {"RecordName":["everyone"], "GeneratedUID":[everyone], "PrimaryGroupID":["12"]},
                {"RecordName":["localaccounts"], "GeneratedUID":[local], "PrimaryGroupID":["61"]},
                {"RecordName":["outer"], "GeneratedUID":[Uuid::new_v4()], "PrimaryGroupID":["333"], "NestedGroups":[nested]},
                {"RecordName":["inner"], "GeneratedUID":[nested], "PrimaryGroupID":["100"], "NestedGroups":[local]},
                {"RecordName":["other"], "GeneratedUID":[cycle], "PrimaryGroupID":["77"], "NestedGroups":[cycle]},
                {"RecordName":["admin"], "GeneratedUID":[Uuid::new_v4()], "PrimaryGroupID":["80"], "NestedGroups":[everyone]}
            ]))?,
            reserved: HashSet::new(),
        };
        assert!(ids.accepts_groups(499, &[499, 12, 61, 333, 100]));
        for extra in [0, 80, 77, 498] {
            assert!(!ids.accepts_groups(499, &[499, extra]));
        }
        ids.rows[1].guid = [Uuid::new_v4()];
        assert!(!ids.accepts_groups(499, &[333]));
        ids.rows[4].gid = ["12".into()];
        assert!(!ids.accepts_groups(499, &[12]));
        Ok(())
    }

    #[test]
    fn service_startup_rejects_login_or_membership_drift_even_with_the_same_uuids() -> Result<()> {
        let principals = ServiceIds::new();
        let [user, group] = principals.edge;
        let [signer, signers] = principals.issuer;
        let good = json!([
            {"RecordName":[EDGE], "GeneratedUID":[group], "PrimaryGroupID":["478"]},
            {"RecordName":[EDGE], "GeneratedUID":[user], "UniqueID":["478"], "PrimaryGroupID":["478"],
                "NFSHomeDirectory":["/var/empty"], "UserShell":["/usr/bin/false"],
                "IsHidden":["1"],"AuthenticationAuthority":[";DisabledUser;"]},
            {"RecordName":[ISSUER], "GeneratedUID":[signers], "PrimaryGroupID":["479"]},
            {"RecordName":[ISSUER], "GeneratedUID":[signer], "UniqueID":["479"], "PrimaryGroupID":["479"],
                "NFSHomeDirectory":["/var/empty"], "UserShell":["/usr/bin/false"],
                "IsHidden":["1"],"AuthenticationAuthority":[";DisabledUser;"]},
            {"RecordName":["other"], "GeneratedUID":[Uuid::new_v4()], "PrimaryGroupID":["77"]}
        ]);
        let validate = |rows| -> Result<()> {
            let ids = Identities {
                rows: serde_json::from_value(rows)?,
                reserved: HashSet::new(),
            };
            assert!(ids.service_records(478, 479, principals, false)?.is_empty());
            Ok(())
        };
        validate(good.clone())?;
        let mut hidden = good.clone();
        hidden[1]
            .as_object_mut()
            .unwrap()
            .remove("AuthenticationAuthority");
        assert!(validate(hidden.clone()).is_err());
        hidden[1]["AccountDisabled"] = json!(true);
        validate(hidden.clone())?;
        hidden[1]["AuthenticationAuthority"] = json!([";basic;"]);
        assert!(validate(hidden).is_err());
        for (n, key, value) in [
            (0, "GroupMembership", json!(["alice"])),
            (0, "NestedGroups", json!([Uuid::new_v4()])),
            (1, "UserShell", json!(["/bin/sh"])),
            (1, "GeneratedUID", json!([Uuid::new_v4()])),
            (1, "AuthenticationAuthority", json!([])),
            (
                3,
                "AuthenticationAuthority",
                json!([";DisabledUser;", ";basic;"]),
            ),
            (3, "IsHidden", json!(["0"])),
            (3, "NFSHomeDirectory", json!(["/Users/other"])),
            (4, "GroupMembership", json!([EDGE])),
            (4, "GroupMembers", json!([signer])),
            (4, "NestedGroups", json!([signers])),
        ] {
            let mut changed = good.clone();
            changed[n][key] = value;
            assert!(validate(changed).is_err());
        }
        let mut missing = good;
        missing.as_array_mut().unwrap().remove(3);
        assert!(validate(missing).is_err());
        Ok(())
    }
}
