//! Read-only GitHub contract check. Deliberately stop before any guest image,
//! dashboard ticket, checkout, installation or execution of fetched content.
use super::*;
use crate::state::private;
use serde::Deserialize;
use std::{
    env,
    io::{self, IsTerminal, Read},
    num::NonZeroU64,
    path::Path,
};

const BAD_PINS: &str =
    "Check the private pins.json file, repository pin, IDs and full lowercase SHAs.";
const MISMATCH: &str = "GitHub returned a different PR, identity, base or head than expected.";
const UNPROVEN: &str = "The selected change could not be confirmed. The check is inconclusive.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pins {
    repository: String,
    reviewer: NonZeroU64,
    author: NonZeroU64,
    number: NonZeroU64,
    base: String,
    base_sha: String,
    head: String,
}

fn sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && value.bytes().any(|b| b != b'0')
}

fn load(path: &Path) -> Result<(Pins, Github)> {
    if !path.is_absolute()
        || path.file_name().is_none_or(|file| file != "pins.json")
        || path.starts_with(env!("CARGO_MANIFEST_DIR"))
        || path.canonicalize().map_err(|_| BAD_PINS)? != path
    {
        return Err(BAD_PINS);
    }
    let file = private::credential(path).map_err(|_| BAD_PINS)?;
    if file.metadata().map_err(|_| BAD_PINS)?.len() > 4096 {
        return Err(BAD_PINS);
    }
    let pins: Pins = serde_json::from_reader(file.take(4097)).map_err(|_| BAD_PINS)?;
    let config = Github {
        repository: Some(pins.repository.clone()),
        reviewers: vec![pins.reviewer],
        preview_authors: vec![pins.author],
        token_file: Some(path.with_file_name("token")),
        ..Default::default()
    };
    if config.pin().is_none()
        || pins.reviewer == pins.author
        || pins.base.trim().is_empty()
        || !sha(&pins.base_sha)
        || !sha(&pins.head)
        || pins.base_sha == pins.head
    {
        return Err(BAD_PINS);
    }
    Ok((pins, config))
}

fn before(config: &Github, pins: &Pins) -> Result<Approval> {
    let approval = authorize(config, pins.number.get(), &pins.head, None)?;
    if approval.author != pins.author.get()
        || approval.reviewer != pins.reviewer.get()
        || approval.base != pins.base
        || approval.base_sha != pins.base_sha
        || approval.head != pins.head
    {
        return Err(MISMATCH);
    }
    let source = source::fetch(config, &pins.head, None)?;
    if authorize(config, pins.number.get(), &pins.head, None)? != approval {
        return Err(CHANGED);
    }
    eprintln!(
        "Verified review {} and {} files. Tree {}. Bundle SHA-256 {}.",
        approval.review_id, source.files, source.tree, source.sha256
    );
    Ok(approval)
}

enum Change {
    Dismissed,
    NewHead(String),
}

fn after(config: &Github, old: &Approval, change: Change) -> Result<()> {
    let rejection = authorize(config, old.number, &old.head, None).err();
    let head = match &change {
        Change::Dismissed if rejection == Some(APPROVAL) => &old.head,
        Change::NewHead(new) if rejection == Some(CHANGED) && sha(new) && new != &old.head => new,
        _ => return Err(UNPROVEN),
    };

    // Rejection alone could mean a truncated review page, missing PR, wrong
    // base, or another cause. Require direct evidence about this same PR.
    let (repo, repo_id) = config.pin().ok_or(BAD_PINS)?;
    let endpoint = format!("repos/{repo}/pulls/{}", old.number);
    let read = |endpoint: &str| -> Result<Value> {
        serde_json::from_slice(&github(config, None, &[endpoint], 2 * 1024 * 1024)?)
            .map_err(|_| INVALID)
    };
    let pull = read(&endpoint)?;
    if pull["id"] != old.pull_id
        || pull["number"] != old.number
        || pull["user"]["id"] != old.author
        || pull["draft"] != false
        || pull["state"] != "open"
        || pull["base"]["repo"]["id"] != repo_id
        || pull["base"]["ref"] != old.base
        || pull["base"]["sha"] != old.base_sha
        || pull["head"]["repo"]["id"] != repo_id
        || pull["head"]["sha"] != *head
    {
        return Err(MISMATCH);
    }
    if matches!(change, Change::Dismissed) {
        let review = read(&format!("{endpoint}/reviews/{}", old.review_id))?;
        if review["id"] != old.review_id
            || review["user"]["id"] != old.reviewer
            || review["commit_id"] != old.head
            || review["state"] != "DISMISSED"
        {
            return Err(UNPROVEN);
        }
    }
    Ok(())
}

fn prompt() -> Result<String> {
    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .map_err(|_| "Input failed.")?;
    Ok(input.trim().to_owned())
}

#[test]
#[ignore = "requires scripts/check-review-github, a private test fixture and interactive consent"]
fn github_read_only() -> Result<()> {
    if !io::stdin().is_terminal() {
        return Err("Use an interactive terminal.");
    }
    let mode = env::var("PARCELA_TEST_GITHUB_CHANGE").map_err(|_| BAD_PINS)?;
    if !matches!(mode.as_str(), "approved" | "dismissed" | "changed-head") {
        return Err(BAD_PINS);
    }
    let path = env::var_os("PARCELA_TEST_GITHUB_PINS").ok_or(BAD_PINS)?;
    let (pins, config) = load(Path::new(&path))?;
    eprintln!(
        "Read from GitHub.com for {} PR {} at {}? Type CHECK to continue.",
        pins.repository, pins.number, pins.head
    );
    if prompt()? != "CHECK" {
        return Err("Cancelled before opening the token.");
    }
    let old = before(&config, &pins)?;
    if mode == "approved" {
        println!("Verified approved revision on GitHub.");
        return Ok(());
    }
    let change = if mode == "dismissed" {
        eprintln!("After the reviewer’s approval is dismissed on GitHub, type DISMISSED.");
        if prompt()? != "DISMISSED" {
            return Err("Cancelled.");
        }
        Change::Dismissed
    } else {
        eprintln!("After the PR head changes, enter its new full lowercase commit SHA.");
        let new = prompt()?;
        if !sha(&new) || new == old.head {
            return Err("Expected a different full head SHA.");
        }
        Change::NewHead(new)
    };
    after(&config, &old, change)?;
    println!("Verified {mode} on GitHub. Parcela rejected the old approval.");
    Ok(())
}

#[test]
fn private_pins_cannot_choose_a_program_or_a_login() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let path = dir.path().canonicalize().unwrap().join("pins.json");
    let mut input = json!({
        "repository":"acme/shop#123", "number":9, "author":765, "reviewer":45,
        "base":"main", "base_sha":"a".repeat(40), "head":"b".repeat(40)
    });
    private::write_json(&path, &input).unwrap();
    let (_, cfg) = load(&path).unwrap();
    assert!(cfg.cli.is_none() && cfg.review_image.is_none());
    assert_eq!(cfg.token_file, Some(path.with_file_name("token")));
    for (key, value) in [
        ("cli", json!("/tmp/gh")),
        ("token_file", json!("/tmp/other")),
        ("author", json!(45)),
        ("head", json!("bad")),
        ("repository", json!("acme/shop")),
    ] {
        let mut invalid = input.clone();
        invalid[key] = value;
        private::write_json(&path, &invalid).unwrap();
        assert!(load(&path).is_err());
    }
    input["number"] = json!(0);
    private::write_json(&path, &input).unwrap();
    assert!(load(&path).is_err());
}

#[test]
fn only_the_requested_change_passes_the_second_check() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let home = dir.path().canonicalize().unwrap();
    let pins = home.join("pins.json");
    private::write_json(
        &pins,
        &json!({
            "repository":"acme/shop#123", "number":9, "author":765, "reviewer":45,
            "base":"main", "base_sha":"a".repeat(40), "head":"b".repeat(40)
        }),
    )
    .unwrap();
    let (pins, mut config) = load(&pins).unwrap();
    let cli = home.join("fake-gh");
    private::write_bytes(&home.join("token"), b"github_pat_fixture").unwrap();
    private::write_executable(
        &cli,
        br#"#!/bin/sh
set -eu
test "$GH_TOKEN" = github_pat_fixture
test "$1 $2 $3" = 'api --hostname github.com'
cd "${0%/*}"
case "$4" in
    graphql)
        case "$*" in
            *ReviewCommit*) cat commit ;;
            *ReviewBlobs*) cat blobs ;;
            *pullRequests*) cat metadata ;;
            *) exit 1 ;;
        esac ;;
    repos/acme/shop/pulls/9) cat pull ;;
    repos/acme/shop/pulls/9/reviews\?per_page=100) cat reviews ;;
    repos/acme/shop/pulls/9/reviews/81) cat review ;;
    repos/acme/shop/git/trees/98cefaba7b20c65944e7982176a46a3cf638fd13\?recursive=1) cat tree ;;
    *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    config.cli = Some(cli);
    let write = |kind: &str, value: Value| private::write_json(&home.join(kind), &value).unwrap();
    let graph = |kind: &str, mut repo: Value| {
        repo["databaseId"] = json!(123);
        repo["nameWithOwner"] = json!("acme/shop");
        write(
            kind,
            json!({"data":{"viewer":{"databaseId":45},"repository":repo}}),
        );
    };
    let head = |oid: &str| {
        graph(
            "metadata",
            json!({"viewerPermission":"ADMIN", "defaultBranchRef":{"name":"main"},
            "pullRequests":{"nodes":[{"number":9,"title":"Test","baseRefName":"main",
            "baseRefOid":pins.base_sha,"headRefOid":oid,"headRepository":{"databaseId":123},"isDraft":false}]}}),
        );
        write(
            "pull",
            json!({"id":90,"number":9,"state":"open","draft":false,"user":{"id":765},
            "base":{"repo":{"id":123},"ref":"main","sha":pins.base_sha},"head":{"repo":{"id":123},"sha":oid}}),
        );
    };
    let review =
        |state: &str| json!({"id":81,"user":{"id":45},"state":state,"commit_id":pins.head});
    let tree = "98cefaba7b20c65944e7982176a46a3cf638fd13";
    let blob = "8f1188e8bde9a1f689e8575eea578c4ed46e7f8e";
    head(&pins.head);
    graph(
        "commit",
        json!({"head":{"oid":pins.head,"tree":{"oid":tree}}}),
    );
    write(
        "tree",
        json!({"sha":tree,"truncated":false,"tree":[
        {"path":"index.html","type":"blob","mode":"100644","size":9,"sha":blob}]}),
    );
    graph(
        "blobs",
        json!({"b0":{"oid":blob,"text":"reviewed\n","isTruncated":false}}),
    );
    write("reviews", json!([review("APPROVED")]));
    let old = before(&config, &pins).unwrap();
    assert!(after(&config, &old, Change::Dismissed).is_err());
    write("reviews", json!([review("DISMISSED")]));
    write("review", review("COMMENTED"));
    assert!(after(&config, &old, Change::Dismissed).is_err());
    write("review", review("DISMISSED"));
    after(&config, &old, Change::Dismissed).unwrap();
    head(&"c".repeat(40));
    assert!(after(&config, &old, Change::NewHead("d".repeat(40))).is_err());
    after(&config, &old, Change::NewHead("c".repeat(40))).unwrap();
    std::fs::remove_file(home.join("metadata")).unwrap();
    assert!(after(&config, &old, Change::NewHead("c".repeat(40))).is_err());
}
