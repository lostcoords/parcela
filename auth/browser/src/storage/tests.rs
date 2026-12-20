use super::*;
use files::{DATA, DIR, NEXT};
use std::{
    fs::{self, File, Permissions},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::PathBuf,
};
use tempfile::TempDir;

fn scope() -> Scope {
    Scope::new(
        Uuid::from_u128(1),
        Uuid::from_u128(2),
        "fixture",
        "parcela-zzzzzzzzzzzzzzzz.tailfixture.ts.net",
    )
    .unwrap()
}

fn private_dir() -> (TempDir, PathBuf) {
    let dir = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    // macOS may give us a temp path through a system symlink.
    let path = dir.path().canonicalize().unwrap();
    (dir, path)
}

fn fixture() -> (TempDir, PathBuf, PathBuf) {
    let (owner, path) = private_dir();
    let data = path.join(DIR).join(DATA);
    Store::initialize(&path, scope()).unwrap();
    (owner, path, data)
}

fn mode(path: &Path, bits: u32) {
    fs::set_permissions(path, Permissions::from_mode(bits)).unwrap();
}

fn denied(path: &Path) {
    assert!(Store::open(path, scope()).is_err());
    assert!(Store::initialize(path, scope()).is_err());
}

#[test]
fn one_writer_holds_the_lease_and_reopen_never_initializes() {
    let (_owner, path) = private_dir();
    assert!(Store::open(&path, scope()).is_err());
    assert!(!path.join(DIR).exists());
    let store = Store::initialize(&path, scope()).unwrap();
    let dir = fs::metadata(path.join(DIR)).unwrap();
    let file = fs::metadata(path.join(DIR).join(DATA)).unwrap();
    assert!(dir.is_dir() && file.is_file());
    assert_eq!(dir.mode() & 0o7777, 0o700);
    assert_eq!(file.mode() & 0o7777, 0o600);
    assert_eq!(file.nlink(), 1);
    assert_eq!(dir.uid(), getuid().as_raw());
    assert_eq!(file.uid(), getuid().as_raw());
    denied(&path);
    let account = store.connect(&[]).unwrap();
    denied(&path);
    drop(account);
    let store = Store::open(&path, scope()).unwrap();
    assert!(store.inventory().is_empty());
    drop(store);
    fs::remove_file(path.join(DIR).join(DATA)).unwrap();
    denied(&path);
}

#[test]
fn exact_scope_owner_and_schema_are_required_even_when_empty() {
    let (_owner, path, data) = fixture();
    let mut other = scope();
    other.enrollment = Uuid::new_v4();
    assert!(Store::open(&path, other).is_err());
    let mut other = scope();
    other.installation = Uuid::new_v4();
    assert!(Store::open(&path, other).is_err());
    let mut other = scope();
    other.tailnet.push('x');
    assert!(Store::open(&path, other).is_err());
    let mut other = scope();
    other.fqdn.insert(0, 'x');
    assert!(Store::open(&path, other).is_err());
    let bytes = fs::read(&data).unwrap();
    let original: serde_json::Value = serde_json::from_slice(&bytes[32..]).unwrap();
    for (name, value) in [
        ("version", 2),
        ("version", 4),
        ("owner", getuid().as_raw().wrapping_add(1)),
        ("unknown", 0),
    ] {
        let mut changed = original.clone();
        changed[name] = value.into();
        let body = serde_json::to_vec(&changed).unwrap();
        let bad = [Sha256::digest(&body).as_slice(), &body].concat();
        fs::write(&data, &bad).unwrap();
        denied(&path);
        assert_eq!(fs::read(&data).unwrap(), bad);
    }
}

#[test]
fn owner_history_is_strict_bounded_and_cannot_include_a_credential() {
    let (_owner, path, _data) = fixture();
    let mut store = Store::open(&path, scope()).unwrap();
    let mut next = store.state.clone();
    for id in 1..=HISTORY + 2 {
        let binding = Binding::new(scope(), "desktop", id as u64, [42; 32]).unwrap();
        next.record(&binding, Decision::OwnerSuspended).unwrap();
    }
    store.save(next).unwrap();
    drop(store);
    let mut store = Store::open(&path, scope()).unwrap();
    let events = store.history();
    assert_eq!(events.len(), HISTORY);
    assert_eq!(events.first().unwrap().user, 3);
    assert_eq!(events.last().unwrap().user, HISTORY as u64 + 2);
    let event = &events[0];
    assert_eq!(
        serde_json::to_value(event).unwrap(),
        serde_json::json!({
            "at_unix":event.at_unix,
            "node":"desktop",
            "user":3,
            "decision":"owner_suspended"
        })
    );
    let original = store.state.bytes().unwrap();
    let mut oversized = store.state.clone();
    oversized.history.push(event.clone());
    assert!(store.save(oversized).is_err());
    let mut invalid = store.state.clone();
    invalid.history[0].node = "other\naccount".into();
    assert!(store.save(invalid).is_err());
    assert_eq!(original, store.state.bytes().unwrap());
    let mut invalid: serde_json::Value = serde_json::from_slice(&original).unwrap();
    invalid["history"][0]["digest"] = serde_json::json!("credential");
    assert!(serde_json::from_value::<Snapshot>(invalid).is_err());
}

#[test]
fn no_links_or_shared_permissions_at_any_private_path() {
    let (_owner, path, data) = fixture();
    let dir = path.join(DIR);
    for (name, public, private) in [
        (&path, 0o755, 0o700),
        (&dir, 0o750, 0o700),
        (&data, 0o640, 0o600),
    ] {
        mode(name, public);
        denied(&path);
        assert_eq!(fs::metadata(name).unwrap().mode() & 0o7777, public);
        mode(name, private);
    }
    let link = path.join("second");
    fs::hard_link(&data, &link).unwrap();
    denied(&path);
    fs::remove_file(&link).unwrap();
    for name in [&data, &dir] {
        fs::rename(name, &link).unwrap();
        symlink(&link, name).unwrap();
        denied(&path);
        fs::remove_file(name).unwrap();
        fs::rename(&link, name).unwrap();
    }
    symlink(&path, &link).unwrap();
    denied(&link);
    denied(&link.join(DIR));
    assert!(Store::open(&path, scope()).is_ok());
}

#[test]
fn truncated_corrupt_oversized_and_nonregular_files_are_never_reset() {
    let (_owner, path, data) = fixture();
    let mut bytes = fs::read(&data).unwrap();
    bytes[0] ^= 1;
    for bad in [&bytes[..], &bytes[..16], &[]] {
        fs::write(&data, bad).unwrap();
        denied(&path);
        assert_eq!(fs::read(&data).unwrap(), bad);
    }
    File::options()
        .write(true)
        .open(&data)
        .unwrap()
        .set_len(4 * 1024 * 1024 + 1)
        .unwrap();
    denied(&path);
    fs::remove_file(&data).unwrap();
    fs::create_dir(&data).unwrap();
    mode(&data, 0o600);
    denied(&path);
    mode(&data, 0o700);
}

#[test]
fn orphan_write_blocks_previous_data_and_never_follows_a_marker_link() {
    let (_owner, path, data) = fixture();
    let mut store = Store::open(&path, scope()).unwrap();
    let original = fs::read(&data).unwrap();
    let marker = path.join(DIR).join(NEXT);
    symlink(&data, &marker).unwrap();
    assert!(store.save(store.state.clone()).is_err());
    assert_eq!(fs::read(&data).unwrap(), original);
    drop(store);
    denied(&path);
    fs::remove_file(&marker).unwrap();
    fs::write(&marker, b"interrupted").unwrap();
    mode(&marker, 0o600);
    denied(&path);
    assert_eq!(fs::read(&marker).unwrap(), b"interrupted");
    assert_eq!(fs::read(&data).unwrap(), original);
}

#[test]
fn a_writer_never_overwrites_a_substituted_directory_or_changed_file() {
    let (_owner, path, data) = fixture();
    let mut store = Store::open(&path, scope()).unwrap();
    let moved = path.join("moved");
    fs::rename(path.join(DIR), &moved).unwrap();
    Store::initialize(&path, scope()).unwrap();
    assert!(store.save(store.state.clone()).is_err());
    drop(store);
    let mut store = Store::open(&path, scope()).unwrap();
    fs::write(&data, b"changed").unwrap();
    assert!(store.save(store.state.clone()).is_err());
    assert_eq!(fs::read(data).unwrap(), b"changed");
}

#[test]
fn unexpected_machine_bindings_cannot_restore_an_empty_account() {
    let (_owner, path, _) = fixture();
    let supplied = Binding {
        scope: scope(),
        node: "mac".into(),
        user: 17,
        digest: [1; 32],
    };
    assert!(
        Store::open(&path, scope())
            .unwrap()
            .connect(&[supplied])
            .is_err()
    );
    assert!(Store::open(&path, scope()).unwrap().connect(&[]).is_ok());
}

#[test]
fn a_late_refusal_restores_only_the_closed_snapshot() {
    let (_owner, path, data) = fixture();
    let mut store = Store::open(&path, scope()).unwrap();
    let original = fs::read(&data).unwrap();
    let pending = path.join(DIR).join(NEXT);
    let error = store
        .files
        .activate(b"unapproved", || {
            assert_eq!(fs::read(&pending).unwrap(), original);
            assert_eq!(&fs::read(&data).unwrap()[32..], b"unapproved");
            false
        })
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(!pending.exists());
    assert_eq!(fs::read(&data).unwrap(), original);
    drop(store);
    Store::open(&path, scope()).unwrap();
}

#[test]
fn compare_and_swap_requires_the_same_stable_peer_and_a_new_digest() {
    let old = Binding::new(scope(), "mac", 17, [1; 32]).unwrap();
    let next = Binding::new(scope(), "mac", 17, [2; 32]).unwrap();
    assert!(next.replaces(&old));
    assert!(!old.replaces(&old));
    let mut other = scope();
    other.enrollment = Uuid::new_v4();
    for wrong in [
        Binding::new(other, "mac", 17, [2; 32]).unwrap(),
        Binding::new(scope(), "mac", 18, [2; 32]).unwrap(),
        Binding::new(scope(), "other", 17, [2; 32]).unwrap(),
    ] {
        assert!(!wrong.replaces(&old));
    }
    assert!(Binding::new(scope(), "", 17, [2; 32]).is_err());
    assert!(Binding::new(scope(), "mac", 0, [2; 32]).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn installed_ancestors_can_deny_listing_but_must_never_accept_links() {
    let (_owner, path) = private_dir();
    let envelope = path.join("account");
    let state = envelope.join("state");
    fs::create_dir_all(&state).unwrap();
    mode(&state, 0o700);
    mode(&envelope, 0o100);
    drop(Store::initialize(&state, scope()).unwrap());
    drop(Store::open(&state, scope()).unwrap());
    symlink(&envelope, path.join("link")).unwrap();
    denied(&path.join("link/state"));
    mode(&envelope, 0o700);
}
