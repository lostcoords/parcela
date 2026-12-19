//! Local Open Directory identities, APFS permissions and executable identity.
//! Numeric UIDs and login names may be reused. Only the enrolled GeneratedUID
//! receives traverse permission on the root-owned account containers.
use super::{User, validate_login};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{CStr, CString, c_char, c_int},
    fs::File,
    os::{fd::AsRawFd, unix::ffi::OsStrExt},
    path::Path,
};
use uuid::Uuid;

unsafe extern "C" {
    fn parcela_local_user(login: *const c_char) -> *mut c_char;
    fn parcela_current_executable(fd: c_int) -> c_int;
    fn parcela_user_uuid(uid: u32, uuid: *mut u8) -> c_int;
    fn parcela_group_uuid(gid: u32, uuid: *mut u8) -> c_int;
    fn parcela_grant(fd: c_int, uuid: *const u8, directory: c_int) -> c_int;
    fn parcela_check_acl(
        path: *const c_char,
        fd: c_int,
        uuid: *const u8,
        directory: c_int,
    ) -> c_int;
}

pub(crate) fn same_image(file: &File) -> bool {
    // SAFETY: borrows a valid descriptor for the duration of the call.
    unsafe { parcela_current_executable(file.as_raw_fd()) == 0 }
}

/// The adapter returns a malloc-owned, NUL-terminated JSON string or NULL.
/// SAFETY: the caller must supply the unconsumed result of an OD adapter.
pub(crate) unsafe fn decode<T: serde::de::DeserializeOwned>(raw: *mut c_char) -> Result<T> {
    ensure!(!raw.is_null(), "local Open Directory lookup failed");
    // SAFETY: the adapter owns no references after returning. T owns its data.
    let value = unsafe { serde_json::from_slice(CStr::from_ptr(raw).to_bytes()) };
    // SAFETY: matched strndup in the Open Directory adapter.
    unsafe { libc::free(raw.cast()) };
    value.context("invalid local Open Directory record")
}

#[derive(Deserialize)]
struct LocalUser {
    #[serde(rename = "RecordName")]
    names: Vec<String>,
    #[serde(rename = "UniqueID")]
    uid: [String; 1],
    #[serde(rename = "PrimaryGroupID")]
    gid: [String; 1],
    #[serde(rename = "GeneratedUID")]
    guid: [Uuid; 1],
    #[serde(rename = "NFSHomeDirectory")]
    home: [std::path::PathBuf; 1],
    #[serde(rename = "UserShell")]
    shell: [String; 1],
}

pub(crate) fn kernel_uuid(uid: u32) -> Result<Uuid> {
    let mut uuid = [0; 16];
    // SAFETY: mbr_uid_to_uuid requires exactly sixteen writable bytes.
    ensure!(
        unsafe { parcela_user_uuid(uid, uuid.as_mut_ptr()) } == 0,
        "cannot resolve account UUID"
    );
    Ok(Uuid::from_bytes(uuid))
}

/// [user, primary group] in the local directory. The service names and
/// numbers alone cannot authorize an account recreated after deletion.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ServiceIds {
    pub edge: [Uuid; 2],
    pub issuer: [Uuid; 2],
}

impl ServiceIds {
    pub(crate) fn new() -> Self {
        Self {
            edge: [Uuid::new_v4(), Uuid::new_v4()],
            issuer: [Uuid::new_v4(), Uuid::new_v4()],
        }
    }

    pub(crate) fn verify(self, edge: u32, issuer: u32) -> Result<()> {
        for (id, [user, group]) in [(edge, self.edge), (issuer, self.issuer)] {
            let mut bytes = [0u8; 16];
            // SAFETY: mbr_gid_to_uuid needs exactly sixteen writable bytes.
            ensure!(
                kernel_uuid(id)? == user
                    && unsafe { parcela_group_uuid(id, bytes.as_mut_ptr()) } == 0
                    && Uuid::from_bytes(bytes) == group,
                "service user or group UUID changed"
            );
        }
        Ok(())
    }
}

pub(in crate::machine) fn local_user(login: &str) -> Result<User> {
    validate_login(login)?;
    let name = CString::new(login)?;
    // SAFETY: name is live for this call, and decode consumes the OD allocation.
    let account: LocalUser = unsafe { decode(parcela_local_user(name.as_ptr())) }?;
    ensure!(
        account.names.first().is_some_and(|n| n == login),
        "use the canonical local login"
    );
    let [home] = account.home;
    let [shell] = account.shell;
    let user = User {
        uid: account.uid[0].parse()?,
        gid: account.gid[0].parse()?,
        os_uuid: account.guid[0],
        home,
        shell,
    };
    ensure!(
        (501..=i32::MAX as u32).contains(&user.uid)
            && user.gid > 0
            && user.home.is_absolute()
            && !matches!(
                user.shell.as_str(),
                "" | "/usr/bin/false" | "/bin/false" | "/sbin/nologin"
            )
            && !user.os_uuid.is_nil()
            && !user.os_uuid.as_bytes().starts_with(&[
                0xff, 0xff, 0xee, 0xee, 0xdd, 0xdd, 0xcc, 0xcc, 0xbb, 0xbb, 0xaa, 0xaa
            ])
            && kernel_uuid(user.uid)? == user.os_uuid,
        "expected an unambiguous local developer identity for {login:?}"
    );
    Ok(user)
}

pub(crate) fn grant(file: &File, uuid: Uuid, directory: bool) -> Result<()> {
    ensure!(!uuid.is_nil(), "empty enrollment identity");
    // SAFETY: the adapter borrows the fd and the 16-byte UUID only for this call.
    ensure!(
        unsafe { parcela_grant(file.as_raw_fd(), uuid.as_bytes().as_ptr(), directory.into()) } == 0,
        "cannot grant enrollment access"
    );
    file_acl(file, Some(uuid), directory)
}

fn principal(uuid: &Option<Uuid>) -> *const u8 {
    uuid.as_ref()
        .map_or(std::ptr::null(), |id| id.as_bytes().as_ptr())
}

pub(crate) fn file_acl(file: &File, uuid: Option<Uuid>, directory: bool) -> Result<()> {
    // SAFETY: fd and any non-null UUID refer to valid objects during the call.
    ensure!(
        unsafe {
            parcela_check_acl(
                std::ptr::null(),
                file.as_raw_fd(),
                principal(&uuid),
                directory.into(),
            )
        } == 0,
        "unexpected file ACL"
    );
    Ok(())
}

pub(crate) fn path_acl(path: &Path, uuid: Option<Uuid>, search: bool) -> Result<()> {
    let name = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: name and any non-null UUID are borrowed only for the duration of this call.
    ensure!(
        unsafe { parcela_check_acl(name.as_ptr(), -1, principal(&uuid), search.into()) } == 0,
        "unexpected ACL at {}",
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::ipc::uid;
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
    };

    #[test]
    fn image_identity_uses_the_running_vnode() -> Result<()> {
        let exe = File::open(std::env::current_exe()?)?;
        assert!(same_image(&exe));
        assert!(!same_image(&tempfile::tempfile()?));
        Ok(())
    }

    #[test]
    fn proof_and_parent_require_one_matching_uuid_grant() -> Result<()> {
        let root = tempfile::tempdir()?;
        let parent = File::open(root.path())?;
        parent.set_permissions(fs::Permissions::from_mode(0o700))?;
        let proof = File::create(root.path().join("proof"))?;
        proof.set_permissions(fs::Permissions::from_mode(0o400))?;
        let enrolled = kernel_uuid(uid())?;
        file_acl(&proof, None, false)?;
        assert!(file_acl(&proof, Some(enrolled), false).is_err());
        grant(&parent, enrolled, true)?;
        grant(&proof, enrolled, false)?;
        for (file, directory) in [(&parent, true), (&proof, false)] {
            assert_eq!(file.metadata()?.mode() & 0o077, 0);
            assert!(file_acl(file, Some(Uuid::new_v4()), directory).is_err());
            assert!(file_acl(file, Some(enrolled), !directory).is_err());
        }
        path_acl(root.path(), Some(enrolled), true)?;
        assert!(path_acl(root.path(), Some(Uuid::new_v4()), true).is_err());
        assert!(file_acl(&proof, None, false).is_err());
        Ok(())
    }

    #[test]
    fn local_login_and_membership_services_agree() -> Result<()> {
        let login = String::from_utf8(
            std::process::Command::new("/usr/bin/id")
                .arg("-un")
                .output()?
                .stdout,
        )?;
        let user = local_user(login.trim())?;
        assert_eq!(user.uid, uid());
        assert!(!user.os_uuid.is_nil());
        assert!(local_user("_analyticsd").is_err());
        Ok(())
    }
}
