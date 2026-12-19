//! Only Git's canonical uncompressed object bodies enter this parser. It
//! never resolves refs, follows commit parents, applies filters or consults
//! local Git state.
pub(super) mod bundle;
use super::{Launch, Policy, digest, hex};
use anyhow::{Context, Result, bail, ensure};
use sha1::{Digest, Sha1};
use std::{collections::BTreeSet, time::Duration};

const INVALID: &str = "unverified Git object";
const UNSUPPORTED: &str = "unsupported review source";
const LIMIT: &str = "review source limit exceeded";

const MAX_DEPTH: usize = 32;
const MAX_PATH: usize = 1024;
const MAX_ENTRIES: usize = 1024;
const MAX_FILES: usize = 512;
const MAX_FILE: usize = 2 << 20;
const MAX_TOTAL: usize = 16 << 20;
const MAX_METADATA: usize = 2 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Commit,
    Tree,
    Blob,
}

/// A trusted installation-token reader must enforce the deadline and byte
/// cap while receiving the response. Never resolve a ref or a host path.
pub struct Request<'a> {
    pub repository: u64,
    pub slug: &'a str,
    pub kind: Kind,
    pub oid: &'a str,
    pub max_bytes: usize,
    pub expires_at: Duration,
}

/// One raw body without the Git object header. Repository identity and
/// visibility must come from authenticated provider evidence.
pub struct Object<'a> {
    pub repository: u64,
    pub private: bool,
    pub body: &'a [u8],
}

pub trait Objects {
    fn read(&mut self, request: Request<'_>) -> Result<Object<'_>>;
}

pub(super) struct Export {
    pub tree: String,
    pub files: usize,
    pub bytes: Vec<u8>,
}

// SHA-1 identifies Git objects in the supported repository format. The
// sealed transfer and trusted image manifest are checked with SHA-256.
pub(super) fn oid(kind: Kind, body: &[u8]) -> String {
    let name = match kind {
        Kind::Commit => "commit",
        Kind::Tree => "tree",
        Kind::Blob => "blob",
    };
    let mut hash = Sha1::new();
    hash.update(format!("{name} {}\0", body.len()));
    hash.update(body);
    hex(&hash.finalize())
}

fn component(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && name.bytes().all(|c| (b' '..=b'~').contains(&c))
        && !name.contains(['/', '\\', ':'])
        && !name.ends_with(['.', ' '])
        && !name.starts_with(' ')
        && !matches!(
            name.to_ascii_lowercase().as_str(),
            ".git"
                | ".jj"
                | "git~1"
                | "jj~1"
                | ".gitmodules"
                | ".lfsconfig"
                | ".gitconfig"
                | ".git-credentials"
                | ".netrc"
                | ".ssh"
                | ".env"
        )
}

pub(super) fn valid_root(path: &str) -> bool {
    path == "."
        || path.len() <= MAX_PATH
            && path.split('/').count() < MAX_DEPTH
            && path.split('/').all(component)
}

fn root_tree(commit: &[u8]) -> Result<String> {
    let end = commit
        .windows(2)
        .position(|pair| pair == b"\n\n")
        .context(INVALID)?;
    let mut headers = commit[..end].split(|&b| b == b'\n');
    let first = headers
        .next()
        .and_then(|h| h.strip_prefix(b"tree "))
        .context(INVALID)?;
    let tree = std::str::from_utf8(first).map_err(|_| anyhow::anyhow!(INVALID))?;
    ensure!(digest(tree, 40) && !commit.contains(&0), INVALID);
    let mut author = false;
    let mut committer = false;
    let mut extra = false;
    for line in headers {
        ensure!(!line.contains(&b'\r'), INVALID);
        if extra && line.starts_with(b" ") {
            continue;
        }
        let space = line.iter().position(|&b| b == b' ').context(INVALID)?;
        let (key, value) = (&line[..space], &line[space + 1..]);
        ensure!(!key.is_empty() && !value.is_empty(), INVALID);
        match key {
            b"parent" if !author => {
                ensure!(
                    std::str::from_utf8(value).is_ok_and(|s| digest(s, 40)),
                    INVALID
                );
            }
            b"author" if !author => author = true,
            b"committer" if author && !committer => committer = true,
            b"tree" | b"parent" | b"author" | b"committer" => bail!(INVALID),
            _ => {
                ensure!(
                    committer && key.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-'),
                    INVALID
                );
                extra = true;
            }
        }
    }
    ensure!(author && committer, INVALID);
    Ok(tree.to_owned())
}

#[derive(PartialEq, Eq)]
enum Mode {
    Directory,
    Regular,
    Executable,
}

struct Entry {
    mode: Mode,
    name: String,
    id: String,
}

/// A Git tree is ordered by raw name bytes, with a virtual trailing slash
/// on directories. Check aliases independently of that ordering.
fn entries(mut tree: &[u8], remaining: &mut usize) -> Result<Vec<Entry>> {
    ensure!(!tree.is_empty(), UNSUPPORTED);
    let mut seen = BTreeSet::new();
    let mut previous = String::new();
    let mut entries = Vec::new();
    while !tree.is_empty() {
        *remaining = remaining.checked_sub(1).context(LIMIT)?;
        let end = tree.iter().position(|&c| c == 0).context(INVALID)?;
        let field = std::str::from_utf8(&tree[..end]).map_err(|_| anyhow::anyhow!(UNSUPPORTED))?;
        let (mode, name) = field.split_once(' ').context(INVALID)?;
        let mode = match mode {
            "40000" => Mode::Directory,
            "100644" => Mode::Regular,
            "100755" => Mode::Executable,
            _ => bail!(UNSUPPORTED),
        };
        ensure!(
            component(name) && seen.insert(name.to_ascii_lowercase()),
            UNSUPPORTED
        );
        let mut key = name.to_owned();
        if mode == Mode::Directory {
            key.push('/');
        }
        ensure!(key > previous, INVALID);
        previous = key;
        let tail = &tree[end + 1..];
        let bytes = tail.get(..20).context(INVALID)?;
        ensure!(bytes != [0; 20], INVALID);
        entries.push(Entry {
            mode,
            name: name.to_owned(),
            id: hex(bytes),
        });
        tree = &tail[20..];
    }
    Ok(entries)
}

struct Reader<'a, O> {
    objects: &'a mut O,
    policy: &'a Policy,
    launch: &'a Launch,
    metadata: usize,
    remaining: usize,
}

impl<O: Objects> Reader<'_, O> {
    fn read(&mut self, kind: Kind, id: &str, cap: usize) -> Result<&[u8]> {
        self.launch.preparing(self.policy.account)?;
        ensure!(digest(id, 40), INVALID);
        let max_bytes = if kind == Kind::Blob {
            cap
        } else {
            cap.min(self.metadata)
        };
        let object = self
            .objects
            .read(Request {
                repository: self.policy.repository,
                slug: &self.policy.slug,
                kind,
                oid: id,
                max_bytes,
                expires_at: self.launch.valid_until(),
            })
            .map_err(|_| anyhow::anyhow!("private review source unavailable"))?;
        self.launch.preparing(self.policy.account)?;
        ensure!(
            object.private && object.repository == self.policy.repository,
            INVALID
        );
        ensure!(object.body.len() <= max_bytes, LIMIT);
        ensure!(oid(kind, object.body) == id, INVALID);
        if kind != Kind::Blob {
            self.metadata -= object.body.len();
        }
        Ok(object.body)
    }

    fn tree(&mut self, id: &str) -> Result<Vec<Entry>> {
        let mut left = self.remaining;
        let result = entries(self.read(Kind::Tree, id, 256 << 10)?, &mut left)?;
        self.remaining = left;
        Ok(result)
    }

    fn list(&mut self, id: &str, prefix: &str, depth: usize, files: &mut Vec<Entry>) -> Result<()> {
        ensure!(depth <= MAX_DEPTH, LIMIT);
        for mut entry in self.tree(id)? {
            entry.name.insert_str(0, prefix);
            ensure!(entry.name.len() <= MAX_PATH, LIMIT);
            if entry.mode == Mode::Directory {
                entry.name.push('/');
                self.list(&entry.id, &entry.name, depth + 1, files)?;
            } else {
                ensure!(files.len() < MAX_FILES, LIMIT);
                files.push(entry);
            }
        }
        Ok(())
    }
}

fn supported(data: &[u8]) -> bool {
    !data.starts_with(b"version https://git-lfs.github.com/spec/")
        && !data.starts_with(b"version https://hawser.github.com/spec/")
}

pub(super) fn export(
    objects: &mut impl Objects,
    policy: &Policy,
    launch: &Launch,
) -> Result<Export> {
    let mut reader = Reader {
        objects,
        policy,
        launch,
        metadata: MAX_METADATA,
        remaining: MAX_ENTRIES,
    };
    let details = launch.details();
    // Verify both exact commits but walk only the head's permitted tree.
    root_tree(reader.read(Kind::Commit, &details.base, 128 << 10)?)?;
    let mut tree = root_tree(reader.read(Kind::Commit, &details.head, 128 << 10)?)?;
    if policy.root != "." {
        for name in policy.root.split('/') {
            tree = reader
                .tree(&tree)?
                .into_iter()
                .find(|entry| entry.mode == Mode::Directory && entry.name == name)
                .context(UNSUPPORTED)?
                .id;
        }
    }
    let mut files = Vec::new();
    reader.list(&tree, "", 1, &mut files)?;
    files.sort_by(|a, b| a.name.cmp(&b.name));
    let mut bytes = bundle::MAGIC.to_vec();
    let mut remaining = MAX_TOTAL;
    for file in &files {
        let data = reader.read(Kind::Blob, &file.id, MAX_FILE.min(remaining))?;
        ensure!(supported(data), UNSUPPORTED);
        remaining -= data.len();
        bytes.extend_from_slice(&(file.name.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&(data.len() as u32).to_be_bytes());
        bytes.push(u8::from(file.mode == Mode::Executable));
        bytes.extend_from_slice(file.name.as_bytes());
        bytes.extend_from_slice(data);
    }
    Ok(Export {
        tree,
        files: files.len(),
        bytes,
    })
}
