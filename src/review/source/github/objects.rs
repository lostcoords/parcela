//! Decode only Git database JSON. The generic source reader verifies the
//! reconstructed object ID before using the tree, filenames or file contents.
use crate::review::{
    authority::https::json::{Named, decode as record, object},
    source::{Kind, Request, digest},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::fmt::Write;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const INVALID: &str = "invalid Git database response";

#[derive(Deserialize)]
struct Entry {
    path: String,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    sha: String,
}

#[derive(Deserialize)]
struct Tree {
    sha: String,
    truncated: bool,
    tree: Vec<Named<Entry>>,
}

fn tree(value: Tree, request: &Request<'_>) -> Result<Vec<u8>> {
    ensure!(value.sha == request.oid && !value.truncated, INVALID);
    // Preserve the server's ordering. No recursive listings, sorting, or
    // implicit conversion of submodules and symbolic links to regular files.
    let mut body = Vec::new();
    for Named(entry) in value.tree {
        let mode = match (entry.mode.as_str(), entry.kind.as_str()) {
            ("040000", "tree") => "40000",
            ("100644" | "100755", "blob") => &entry.mode,
            _ => bail!(INVALID),
        };
        ensure!(
            !entry.path.is_empty()
                && !entry.path.contains(['\0', '/'])
                && digest(&entry.sha, 40)
                && body.len() + mode.len() + 22 + entry.path.len() <= request.max_bytes,
            INVALID
        );
        body.extend_from_slice(mode.as_bytes());
        body.push(b' ');
        body.extend_from_slice(entry.path.as_bytes());
        body.push(0);
        for offset in (0..40).step_by(2) {
            body.push(u8::from_str_radix(&entry.sha[offset..offset + 2], 16)?);
        }
    }
    Ok(body)
}

#[derive(Deserialize)]
struct Blob {
    sha: String,
    size: usize,
    content: String,
    encoding: String,
}

fn blob(mut value: Blob, request: &Request<'_>) -> Result<Vec<u8>> {
    ensure!(
        value.sha == request.oid && value.size <= request.max_bytes && value.encoding == "base64",
        INVALID
    );
    // GitHub wraps Base64 at LF boundaries. Reject all other nonalphabet bytes.
    value.content.retain(|c| c != '\n');
    ensure!(value.content.len() == value.size.div_ceil(3) * 4, INVALID);
    let body = STANDARD.decode(value.content)?;
    ensure!(body.len() == value.size, INVALID);
    Ok(body)
}

#[derive(Deserialize)]
struct Ref {
    sha: String,
}

#[derive(Deserialize)]
struct Signature {
    payload: Option<String>,
    signature: Option<String>,
    reason: String,
}

#[derive(Deserialize)]
struct Identity {
    name: String,
    email: String,
    date: String,
}

#[derive(Deserialize)]
struct Commit {
    sha: String,
    #[serde(deserialize_with = "object")]
    tree: Ref,
    parents: Vec<Named<Ref>>,
    #[serde(deserialize_with = "object")]
    author: Identity,
    #[serde(deserialize_with = "object")]
    committer: Identity,
    message: String,
    #[serde(deserialize_with = "object")]
    verification: Signature,
}

fn identity(body: &mut String, role: &str, value: Identity) -> Result<()> {
    ensure!(
        [&value.name, &value.email]
            .iter()
            .all(|s| !s.contains(['<', '>', '\n', '\r', '\0'])),
        INVALID
    );
    let date = OffsetDateTime::parse(&value.date, &Rfc3339)?;
    let minutes = date.offset().whole_minutes();
    ensure!(
        date.nanosecond() == 0 && date.offset().seconds_past_minute() == 0,
        INVALID
    );
    let sign = if minutes < 0 { '-' } else { '+' };
    let minutes = minutes.unsigned_abs();
    writeln!(
        body,
        "{role} {} <{}> {} {sign}{:02}{:02}",
        value.name,
        value.email,
        date.unix_timestamp(),
        minutes / 60,
        minutes % 60
    )?;
    Ok(())
}

fn commit(value: Commit, request: &Request<'_>) -> Result<Vec<u8>> {
    ensure!(
        value.sha == request.oid && digest(&value.tree.sha, 40),
        INVALID
    );
    let mut prefix = format!("tree {}\n", value.tree.sha);
    for Named(parent) in value.parents {
        ensure!(digest(&parent.sha, 40), INVALID);
        writeln!(prefix, "parent {}", parent.sha)?;
    }
    let body = match (value.verification.payload, value.verification.signature) {
        // The payload retains original dates and headers. Reconstruct the
        // multiline gpgsig field. This makes no assertion about the signer.
        (Some(payload), Some(signature)) => {
            let (headers, message) = payload.split_once("\n\n").context(INVALID)?;
            ensure!(
                headers.starts_with(&prefix)
                    && !signature.is_empty()
                    && !signature.contains(['\r', '\0'])
                    && !headers.lines().any(|s| s.starts_with("gpgsig ")),
                INVALID
            );
            // GitHub includes a trailing newline in its signature. It
            // becomes an empty continuation line in the Git object.
            format!(
                "{headers}\ngpgsig {}\n\n{message}",
                signature.replace('\n', "\n ")
            )
        }
        (None, None) if value.verification.reason == "unsigned" => {
            // REST may normalize the timezone or message. Do not guess
            // missing bytes. A different object ID fails verification.
            identity(&mut prefix, "author", value.author)?;
            identity(&mut prefix, "committer", value.committer)?;
            prefix.push('\n');
            prefix.push_str(&value.message);
            prefix
        }
        _ => bail!(INVALID),
    };
    ensure!(body.len() <= request.max_bytes, INVALID);
    Ok(body.into_bytes())
}

pub(super) fn decode(bytes: &[u8], request: &Request<'_>) -> Result<Vec<u8>> {
    (|| match request.kind {
        Kind::Commit => commit(record(bytes)?, request),
        Kind::Tree => tree(record(bytes)?, request),
        Kind::Blob => blob(record(bytes)?, request),
    })()
    .map_err(|_| anyhow::anyhow!(INVALID))
}
