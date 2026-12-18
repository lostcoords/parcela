//! Account defaults, exclusively for the dashboard origin. YAML, arbitrary
//! setting names, trusted paths, shell commands and secrets never cross the API.
use super::FrontDoor;
use crate::state::{
    host::{self, Host},
    private,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, io::ErrorKind, num::NonZeroU32, os::unix::fs::MetadataExt, path::Path};

type Reply = (u16, &'static str, Vec<u8>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    revision: String,
    badge: bool,
    telemetry: bool,
    updates: bool,
    // Null explicitly removes the limit. A missing field must not do that.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    environments: Option<NonZeroU32>,
}

fn view(host: &Host, door: FrontDoor, state: &Path, editable: bool) -> Value {
    let sharing = &host.sharing;
    let ports = host.backend_ports();
    // Older installations stored opt-out here until an explicit host preference was set.
    let telemetry = host.telemetry.unwrap_or_else(|| {
        private::read_json::<Value>(&state.join("telemetry.json"))
            .map_or(true, |old| old["enabled"] != false)
    });
    let mut data = json!({
        "editable":editable,
        "badge":host.badge.unwrap_or(true),
        "telemetry":telemetry,
        "updates":host.updates.unwrap_or(true),
        "environments":host.limits.environments,
        "trust":host.trust.unwrap_or(true),
        "proxy_port":door.https,
        "relay":door.relay,
        "backend_ports":format!("{}-{}", ports.start(), ports.end()),
        "sharing":{
            "domains":sharing.domains,
            "domain_port":sharing.domain_port.unwrap_or(crate::share::DOMAIN_PORT),
            "service":sharing.service.is_some(),
            "lan":sharing.lan.unwrap_or(false),
            "lan_alias":sharing.lan_alias,
            "lan_relay":sharing.lan_relay.unwrap_or(false),
            "lan_ip":sharing.lan_ip,
            "tailscale":sharing.tailscale.unwrap_or(false),
            "previews":sharing.previews.unwrap_or(false),
            "pair_domains":sharing.pair_domains.unwrap_or(false),
        },
        "github":{
            "repository":host.github.pin().map(|(slug, _)| slug),
            "reviewers":host.github.reviewers.len(),
            "preview_authors":host.github.preview_authors.len(),
            "credential":host.github.token_file.is_some(),
            "app_inbox":host.github.inbox_file.is_some(),
            "image":host.github.review_image.is_some(),
            "reporting_enabled":host.github.checks_file.is_some(),
        }
    });
    // Hash only the public projection. Non-visible fields are always preserved
    // from the current file, never copied from the browser's earlier view.
    let digest = Sha256::digest(data.to_string().as_bytes());
    data["revision"] = Value::String(digest.iter().map(|byte| format!("{byte:02x}")).collect());
    data
}

fn error(code: u16, message: &str) -> Reply {
    (
        code,
        "application/json",
        json!({"error": message}).to_string().into_bytes(),
    )
}

pub(super) fn respond(
    method: &str,
    target: &str,
    input: Option<&str>,
    door: FrontDoor,
    state: &Path,
) -> Reply {
    if target != "/api/settings" {
        return error(400, "Settings does not accept query parameters.");
    }
    let Ok(path) = host::path() else {
        return error(500, "Check the account config path.");
    };
    let change = match method {
        "GET" | "HEAD" => None,
        "POST" => {
            let Some(prefs) = input
                .filter(|s| s.len() <= 512)
                .and_then(|s| serde_json::from_str(s).ok())
            else {
                return error(
                    400,
                    "Check the preferences and use a positive environment limit or leave it empty.",
                );
            };
            Some(prefs)
        }
        _ => return error(405, "Use GET or POST."),
    };
    update(&path, door, state, change)
}

// User-managed symlinks, hardlinks, read-only config and special files
// (including the test suite's /dev/null) must never be replaced by the UI.
fn editable(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    // SAFETY: getuid has no pointers or failure case.
    let uid = unsafe { libc::getuid() };
    let writable = |meta: &fs::Metadata| meta.uid() == uid && meta.mode() & 0o222 == 0o200;
    let Some(parent) = path.parent() else {
        return false;
    };
    match fs::symlink_metadata(parent) {
        Ok(meta) if meta.is_dir() && writable(&meta) => (),
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        _ => return false,
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => meta.is_file() && meta.nlink() == 1 && writable(&meta),
        Err(e) => e.kind() == ErrorKind::NotFound,
    }
}

fn update(path: &Path, door: FrontDoor, state: &Path, change: Option<Preferences>) -> Reply {
    let can_edit = editable(path);
    let _lock = if change.is_some() {
        if !can_edit {
            return error(403, "Account settings are read-only.");
        }
        let Ok(lock) = host::edit_lock(path) else {
            return error(409, "Account settings are busy. Reload and try again.");
        };
        Some(lock)
    } else {
        None
    };
    let Ok(mut host) = Host::load(path) else {
        return error(500, "Check the account config with parcela config list.");
    };
    let mut data = view(&host, door, state, can_edit);
    if let Some(prefs) = change {
        if data["revision"] != prefs.revision {
            return error(409, "Account settings changed. Reload before saving.");
        }
        // Preserve unset defaults, including any previous telemetry opt-out.
        if data["badge"] != prefs.badge {
            host.badge = Some(prefs.badge);
        }
        if data["updates"] != prefs.updates {
            host.updates = Some(prefs.updates);
        }
        if data["telemetry"] != prefs.telemetry {
            host.telemetry = Some(prefs.telemetry);
        }
        host.limits.environments = prefs.environments;
        let next = view(&host, door, state, can_edit);
        if next != data && host.save(path).is_err() {
            return error(500, "Could not save account settings.");
        }
        data = next;
    }
    (200, "application/json", data.to_string().into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefs(revision: &str) -> Preferences {
        Preferences {
            revision: revision.into(),
            telemetry: false,
            updates: false,
            badge: false,
            environments: NonZeroU32::new(3),
        }
    }

    #[test]
    fn preferences_are_typed_complete_and_have_no_privileged_keys() {
        let mut valid = json!({"revision":"r", "badge":true, "telemetry":false,
            "updates":true, "environments":null});
        assert!(serde_json::from_value::<Preferences>(valid.clone()).is_ok());
        for (name, value) in [
            ("environments", json!(0)),
            ("environments", json!(-1)),
            ("environments", json!(4294967296u64)),
            ("trust", json!(true)),
            ("sharing", json!({"lan":true})),
            ("proxy.port", json!(8080)),
            ("github", json!({"reviewers":[42]})),
            ("env.command", json!("echo hi")),
            ("telemetry", json!("true")),
        ] {
            let mut changed = valid.clone();
            changed[name] = value;
            assert!(
                serde_json::from_value::<Preferences>(changed).is_err(),
                "{name}"
            );
        }
        valid.as_object_mut().unwrap().remove("environments");
        assert!(serde_json::from_value::<Preferences>(valid).is_err());
    }

    #[test]
    fn host_updates_are_private_and_checked_against_latest_config() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = root.join("config.yaml");
        let request = |change| update(&path, FrontDoor::on(30981), root, change);
        let mut host = Host::parse(
            r#"
sharing: {domains: [team.example.com]}
github: {repository: "acme/shop#123", reviewers: [42], token_file: /private/github}
env: {command: "secret"}
"#,
        )
        .unwrap();
        host.save(&path).unwrap();
        let (code, _, body) = request(None);
        assert_eq!(code, 200);
        let view: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(view["github"]["repository"], "acme/shop");
        assert_eq!(view["github"]["reviewers"], 1);
        assert_eq!(view["github"]["credential"], true);
        assert_eq!(view["proxy_port"], 30981);
        assert_eq!(view["sharing"]["domains"], json!(["team.example.com"]));
        assert_eq!(view["badge"], true);
        assert_eq!(view["editable"], true);
        for secret in ["secret", "/private", "token_file", "env.command"] {
            assert!(!view.to_string().contains(secret));
        }
        let revision = view["revision"].as_str().unwrap();
        // The CLI might have changed an unrelated setting since the page loaded.
        host.env.command = Some("new secret".into());
        host.save(&path).unwrap();
        let lock = host::edit_lock(&path).unwrap();
        assert_eq!(request(Some(prefs(revision))).0, 409);
        drop(lock);
        let (code, _, body) = request(Some(prefs(revision)));
        assert_eq!(code, 200);
        let saved = Host::load(&path).unwrap();
        assert_eq!(saved.env.command, host.env.command);
        assert_eq!(saved.github, host.github);
        assert_eq!(saved.sharing.domains, host.sharing.domains);
        assert_eq!(saved.badge, Some(false));
        assert_eq!(saved.telemetry, Some(false));
        assert_eq!(saved.updates, Some(false));
        assert_eq!(saved.limits.environments, NonZeroU32::new(3));
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(request(Some(prefs(revision))).0, 409);
        let reply: Value = serde_json::from_slice(&body).unwrap();
        let mut reset = prefs(reply["revision"].as_str().unwrap());
        reset.environments = None;
        assert_eq!(request(Some(reset)).0, 200);
        assert_eq!(Host::load(&path).unwrap().limits.environments, None);
    }

    #[test]
    fn first_save_preserves_legacy_opt_out_and_refuses_managed_configs() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("private");
        private::directory(&root).unwrap();
        private::write_json(&root.join("telemetry.json"), &json!({"enabled":false})).unwrap();
        let path = root.join("account/config.yaml");
        let request = |change| update(&path, FrontDoor::on(1443), &root, change);
        let view: Value = serde_json::from_slice(&request(None).2).unwrap();
        assert_eq!(view["telemetry"], false);
        assert!(!path.exists());
        let revision = view["revision"].as_str().unwrap();
        assert_eq!(request(Some(prefs(revision))).0, 200);
        assert_eq!(Host::load(&path).unwrap().telemetry, None);
        let target = root.join("managed");
        fs::rename(&path, &target).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert_eq!(request(Some(prefs(revision))).0, 403);
        assert!(path.is_symlink());
        assert!(!editable(Path::new("/dev/null")));
    }
}
