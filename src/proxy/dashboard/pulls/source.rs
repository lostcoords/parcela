//! Inert source for offline review. GitHub authenticates the commit-to-root
//! mapping. Recompute every tree and blob ID beneath it before returning bytes.
//! No refs, archives, checkout, host paths or guest commands are accepted.
use super::{Github, Result, github};
use serde::Deserialize;
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

const INVALID: &str =
    "Could not verify the exact GitHub source. Check Contents read access and refresh.";
const UNSUPPORTED: &str =
    "Review requires regular files, safe paths and no submodules or symlinks.";
const LIMIT: &str = "Source exceeds the review transfer limits.";
const MAX_FILE: usize = 2 * 1024 * 1024;
const MAX_TOTAL: usize = 16 * 1024 * 1024;

// Never serialize these bytes into a dashboard reply or log them.
pub(super) struct Bundle {
    pub(super) tree: String,
    pub(super) files: usize,
    pub(super) bytes: Vec<u8>,
    pub(super) sha256: String,
}

#[derive(Deserialize)]
struct Tree {
    sha: String,
    truncated: bool,
    tree: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    path: String,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    size: Option<usize>,
    sha: String,
}

type Request<'a> = dyn FnMut(&[&str], usize) -> Result<Vec<u8>> + 'a;

pub(super) fn fetch(config: &Github, sha: &str, viewer: Option<&super::Viewer>) -> Result<Bundle> {
    let started = Instant::now();
    let mut requests = 0;
    collect(config, sha, &mut |args, limit| {
        requests += 1;
        if requests > 64 || started.elapsed() >= Duration::from_secs(90) {
            return Err(LIMIT);
        }
        github(config, viewer, args, limit)
    })
}

fn oid(value: &str) -> Result<&str> {
    if value.len() != 40
        || value.bytes().all(|b| b == b'0')
        || !value.bytes().all(|b| matches!(b,b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(INVALID);
    }
    Ok(value)
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn git_id(kind: &str, data: &[u8]) -> String {
    // SHA-1 here implements Git's existing object format. The review binds
    // the exact bytes of the final transfer separately with SHA-256.
    let mut hash = Sha1::new();
    hash.update(format!("{kind} {}\0", data.len()));
    hash.update(data);
    hex(&hash.finalize())
}

fn objects(
    (slug, id): (&str, u64),
    name: &str,
    fields: &str,
    limit: usize,
    request: &mut Request<'_>,
) -> Result<Value> {
    let (owner, repo) = slug.split_once('/').ok_or(INVALID)?;
    // Only validated hexadecimal OIDs and generated aliases enter the query.
    let query = format!(
        "query=query {name}($owner:String!,$repo:String!) {{ repository(owner:$owner,name:$repo) {{ databaseId nameWithOwner {fields} }} }}"
    );
    let raw = request(
        &[
            "graphql",
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("repo={repo}"),
            "-f",
            &query,
        ],
        limit,
    )?;
    let mut root: Value = serde_json::from_slice(&raw).map_err(|_| INVALID)?;
    if root.get("errors").is_some() {
        return Err(INVALID);
    }
    let repository = &root["data"]["repository"];
    if repository["databaseId"] != id
        || !repository["nameWithOwner"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(slug))
    {
        return Err(INVALID);
    }
    Ok(root["data"]["repository"].take())
}

fn collect(config: &Github, sha: &str, request: &mut Request<'_>) -> Result<Bundle> {
    let pin = config.pin().ok_or(INVALID)?;
    let slug = pin.0;
    let sha = oid(sha)?;
    let commit = objects(
        pin,
        "ReviewCommit",
        &format!("head:object(oid:\"{sha}\") {{ ... on Commit {{ oid tree {{ oid }} }} }}"),
        64 * 1024,
        request,
    )?;
    if commit["head"]["oid"] != sha {
        return Err(INVALID);
    }
    let root = oid(commit["head"]["tree"]["oid"].as_str().ok_or(INVALID)?)?;
    let raw = request(
        &[&format!("repos/{slug}/git/trees/{root}?recursive=1")],
        2 * 1024 * 1024,
    )?;
    let tree: Tree = serde_json::from_slice(&raw).map_err(|_| INVALID)?;
    let entries = tree.verified_files(root)?;

    let mut bytes = b"PARCELA1\n".to_vec();
    let mut remaining = entries.as_slice();
    let mut raw_requests = 0;
    while !remaining.is_empty() {
        // Batch UTF-8 files rather than spending one API request per file.
        let mut fields = String::new();
        let mut size = 0;
        let mut count = 0;
        for entry in remaining.iter().take(50) {
            let n = entry.size.ok_or(INVALID)?;
            if size + n > MAX_FILE {
                break;
            }
            fields.push_str(&format!(
                "b{count}:object(oid:\"{}\") {{ ... on Blob {{ oid text isTruncated }} }} ",
                entry.sha
            ));
            size += n;
            count += 1;
        }
        let objects = objects(pin, "ReviewBlobs", &fields, 64 * 1024 + 6 * size, request)?;
        for (index, file) in remaining[..count].iter().enumerate() {
            let blob = &objects[format!("b{index}")];
            let size = file.size.ok_or(INVALID)?;
            if blob["oid"] != file.sha {
                return Err(INVALID);
            }
            let raw;
            let data = match (
                blob.get("text").ok_or(INVALID)?,
                blob["isTruncated"].as_bool(),
            ) {
                (Value::String(text), Some(false)) => text.as_bytes(),
                (Value::Null, Some(_)) | (Value::String(_), Some(true)) => {
                    raw_requests += 1;
                    if raw_requests > 32 {
                        return Err(LIMIT);
                    }
                    raw = request(
                        &[
                            &format!("repos/{slug}/git/blobs/{}", file.sha),
                            "-H",
                            "Accept: application/vnd.github.raw+json",
                        ],
                        size,
                    )?;
                    raw.as_slice()
                }
                _ => return Err(INVALID),
            };
            if data.len() != size || git_id("blob", data) != file.sha {
                return Err(INVALID);
            }
            bytes.extend_from_slice(&(file.path.len() as u32).to_be_bytes());
            bytes.extend_from_slice(&(size as u32).to_be_bytes());
            bytes.push(u8::from(file.mode == "100755"));
            bytes.extend_from_slice(file.path.as_bytes());
            bytes.extend_from_slice(data);
        }
        remaining = &remaining[count..];
    }
    Ok(Bundle {
        tree: root.to_owned(),
        files: entries.len(),
        sha256: hex(&Sha256::digest(&bytes)),
        bytes,
    })
}

fn safe_path(path: &str) -> bool {
    path.len() <= 1024
        && path.split('/').count() <= 32
        && path.split('/').all(|part| {
            !part.is_empty()
                && part.len() <= 255
                && !part.ends_with(['.', ' '])
                && !part.contains(['\\', ':'])
                && !part.chars().any(char::is_control)
                && !matches!(
                    part.to_ascii_lowercase().as_str(),
                    ".git" | ".jj" | "git~1" | "jj~1"
                )
        })
}

impl Tree {
    /// Reconstruct direct children from the flattened recursive GitHub listing.
    /// Every directory must be declared, have children and match its own OID.
    fn verified_files(&self, root: &str) -> Result<Vec<&Entry>> {
        if self.truncated || self.sha != root || self.tree.is_empty() {
            return Err(INVALID);
        }
        if self.tree.len() > 1024 {
            return Err(LIMIT);
        }
        let mut dirs = BTreeMap::from([("", root)]);
        let mut children = BTreeMap::<&str, BTreeMap<String, &Entry>>::new();
        let mut names = BTreeSet::new();
        let mut files = Vec::new();
        let mut total = 0;
        for entry in &self.tree {
            oid(&entry.sha)?;
            let path = entry.path.as_str();
            if !safe_path(path) || !names.insert(path.to_lowercase()) {
                return Err(UNSUPPORTED);
            }
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            let key = match (entry.kind.as_str(), entry.mode.as_str(), entry.size) {
                ("blob", "100644" | "100755", Some(size)) => {
                    if size > MAX_FILE || total + size > MAX_TOTAL || files.len() >= 512 {
                        return Err(LIMIT);
                    }
                    total += size;
                    files.push(entry);
                    name.to_owned()
                }
                ("tree", "040000", None) => {
                    dirs.insert(path, &entry.sha);
                    // Git sorts directories as if their names end in a slash.
                    format!("{name}/")
                }
                _ => return Err(UNSUPPORTED),
            };
            children.entry(parent).or_default().insert(key, entry);
        }
        if !dirs.keys().eq(children.keys()) {
            return Err(INVALID);
        }
        for (dir, entries) in children {
            let mut data = Vec::new();
            for (name, entry) in entries {
                data.extend_from_slice(entry.mode.trim_start_matches('0').as_bytes());
                data.push(b' ');
                data.extend_from_slice(name.trim_end_matches('/').as_bytes());
                data.push(0);
                for i in (0..40).step_by(2) {
                    data.push(u8::from_str_radix(&entry.sha[i..i + 2], 16).map_err(|_| INVALID)?);
                }
            }
            if git_id("tree", &data) != dirs[dir] {
                return Err(INVALID);
            }
        }
        files.sort_by_key(|entry| &entry.path);
        Ok(files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HEAD: &str = "1111111122222222333333334444444455555555";
    const TEXT: &str = "8f1188e8bde9a1f689e8575eea578c4ed46e7f8e";
    const BINARY: &str = "6b6ee5bf46727db50885a72a9de0de358fd52c31";
    const SUB: &str = "541ee01b45c005dbf116b1cdb2925c25636e4c7c";
    const ROOT: &str = "39cdfea1b00b1f3b15739b20dc24daab00a29c19";

    // lib.txt sorts before lib/ in Git's directory-aware byte order.
    fn responses() -> [Value; 3] {
        [
            json!({"data":{"repository":{"databaseId":123,"nameWithOwner":"Acme/shop",
                "head":{"oid":HEAD,"tree":{"oid":ROOT}}}}}),
            json!({"sha":ROOT,"truncated":false,"tree":[
                {"path":"lib/run","mode":"100755","type":"blob","sha":BINARY,"size":3},
                {"path":"lib","mode":"040000","type":"tree","sha":SUB},
                {"path":"lib.txt","mode":"100644","type":"blob","sha":TEXT,"size":9}
            ]}),
            json!({"data":{"repository":{"databaseId":123,"nameWithOwner":"acme/shop",
                "b0":{"oid":TEXT,"text":"reviewed\n","isTruncated":false},
                "b1":{"oid":BINARY,"text":null,"isTruncated":false}}}}),
        ]
    }

    fn transfer(records: [Value; 3], binary: &[u8]) -> Result<Bundle> {
        let config = Github {
            repository: Some("acme/shop#123".into()),
            ..Default::default()
        };
        let mut index = 0;
        collect(&config, HEAD, &mut |args, limit| {
            let data = match index {
                0 | 2 => {
                    assert_eq!(
                        &args[..5],
                        ["graphql", "-f", "owner=acme", "-f", "repo=shop"]
                    );
                    assert!(args[6].contains(if index == 0 { HEAD } else { BINARY }));
                    serde_json::to_vec(&records[index]).unwrap()
                }
                1 => {
                    assert_eq!(
                        args,
                        [format!("repos/acme/shop/git/trees/{ROOT}?recursive=1")]
                    );
                    serde_json::to_vec(&records[index]).unwrap()
                }
                3 => {
                    assert_eq!(
                        args,
                        [
                            format!("repos/acme/shop/git/blobs/{BINARY}"),
                            "-H".into(),
                            "Accept: application/vnd.github.raw+json".into()
                        ]
                    );
                    if binary.len() > limit {
                        return Err(LIMIT);
                    }
                    binary.to_vec()
                }
                _ => panic!("extra API call"),
            };
            index += 1;
            assert!(data.len() <= limit);
            Ok(data)
        })
    }

    #[test]
    fn invalid_commit_ids_never_reach_the_api() {
        let config = Github {
            repository: Some("acme/shop#123".into()),
            ..Default::default()
        };
        for invalid in [
            "main",
            "HEAD",
            "../repo",
            &"0".repeat(40),
            &"x".repeat(40),
            &"é".repeat(20),
        ] {
            assert!(matches!(
                collect(&config, invalid, &mut |_, _| panic!("API request")),
                Err(INVALID)
            ));
        }
    }

    #[test]
    fn bundle_is_canonical_and_preserves_exact_binary_data_and_modes() {
        let bundle = transfer(responses(), b"\xc3\0\xff").unwrap();
        assert_eq!(bundle.tree, ROOT);
        assert_eq!(bundle.files, 2);
        assert_eq!(bundle.bytes,b"PARCELA1\n\0\0\0\x07\0\0\0\x09\0lib.txtreviewed\n\0\0\0\x07\0\0\0\x03\x01lib/run\xc3\0\xff");
        let mut shuffled = responses();
        shuffled[1]["tree"].as_array_mut().unwrap().reverse();
        let second = transfer(shuffled, b"\xc3\0\xff").unwrap();
        assert_eq!(bundle.sha256, second.sha256);
        assert_eq!(bundle.sha256, hex(&Sha256::digest(&bundle.bytes)));
    }

    #[test]
    fn partial_responses_wrong_objects_and_substituted_bytes_fail_closed() {
        for (record, path, change) in [
            (0, "/data/repository/databaseId", json!(999)),
            (0, "/data/repository/nameWithOwner", json!("acme/other")),
            (0, "/data/repository/head/oid", json!(TEXT)),
            (0, "/data/repository/head/tree/oid", json!("?redirect")),
            (1, "/truncated", json!(true)),
            (1, "/sha", json!(SUB)),
            (1, "/tree/0/sha", json!(TEXT)),
            (1, "/tree/1/sha", json!(TEXT)),
            (1, "/tree/2/path", json!("another")),
            (1, "/tree/0/mode", json!("100644")),
            (1, "/tree/0/size", json!(2)),
            (2, "/data/repository/databaseId", json!(999)),
            (2, "/data/repository/b0/text", json!("tampered\n")),
            (2, "/data/repository/b0/oid", json!(BINARY)),
        ] {
            let mut values = responses();
            *values[record].pointer_mut(path).unwrap() = change;
            assert!(transfer(values, b"\xc3\0\xff").is_err(), "{path}");
        }
        for i in [0, 2] {
            let mut values = responses();
            values[i]["errors"] = json!([{"message":"hidden"}]);
            assert!(matches!(transfer(values, b"\xc3\0\xff"), Err(INVALID)));
        }
        assert!(transfer(responses(), b"abc").is_err());
    }

    #[test]
    fn tree_requires_safe_distinct_names_and_only_regular_files() {
        for path in [
            "",
            ".",
            "./test",
            "../foo",
            "/outside",
            "a//b",
            "folder/",
            "a\\b",
            "a:b",
            "a\0b",
            ".git",
            ".JJ/config",
            "a/.GiT./config",
            "git~1",
            "a\nb",
            "x.",
        ] {
            assert!(!safe_path(path), "{path}");
        }
        for (field, value) in [
            ("path", "LIB.TXT"),
            ("mode", "120000"),
            ("mode", "100664"),
            ("mode", "160000"),
            ("type", "commit"),
        ] {
            let mut records = responses();
            records[1]["tree"][0][field] = json!(value);
            assert!(matches!(transfer(records, b"abc"), Err(UNSUPPORTED)));
        }
        for orphan in [0, 1] {
            let mut records = responses();
            records[1]["tree"].as_array_mut().unwrap().remove(orphan);
            assert!(matches!(transfer(records, b"abc"), Err(INVALID)));
        }
    }

    #[test]
    fn oversized_inputs_are_rejected_before_blob_requests() {
        for (files, size) in [(1, MAX_FILE + 1), (9, MAX_FILE), (513, 1), (1025, 1)] {
            let mut records = responses();
            records[1]["tree"]=Value::Array((0..files).map(|i|json!({
                "path":format!("file{i}"),"mode":"100644","type":"blob","sha":TEXT,"size":size
            })).collect());
            assert!(matches!(transfer(records, b"abc"), Err(LIMIT)));
        }
    }
}
