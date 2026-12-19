//! Installation credentials are used only under a reserved approval.
mod objects;
use super::{Kind, Launch, Manifest, Object, Objects, Policy, Prepared, Request, Reservation};
use crate::review::{
    authority::https::Window,
    installation::{Access, Bound},
};
use anyhow::{Result, ensure};
use std::{fs::File, time::Duration};
impl Bound<'_> {
    /// Issue only after verifying the authority and durable reservation.
    /// Revoke before releasing any boot handles, even when a read fails.
    pub fn prepare<'a>(
        &self,
        manifest: &'a Manifest,
        launch: &'a mut Launch,
        slot: &'a mut Reservation,
        kernel: &File,
        initrd: &File,
    ) -> Result<Prepared<'a>> {
        manifest.check(launch, slot)?;
        let policy = &manifest.policy;
        let expires = launch.valid_until();
        let stopped = launch.revocation();
        let prepared = self
            .with_contents(
                policy.account,
                policy.repository,
                &policy.slug,
                Window::for_launch(launch)?,
                |token| {
                    let mut reader = Reader {
                        token,
                        policy,
                        expires,
                        buffer: Vec::new(),
                    };
                    manifest.prepare(launch, slot, kernel, initrd, &mut reader)
                },
            )
            .inspect_err(|_| stopped.revoke())?;
        manifest
            .check(prepared.launch, prepared.slot)
            .inspect_err(|_| stopped.revoke())?;
        Ok(prepared)
    }
}

struct Reader<'a> {
    token: &'a Access<'a>,
    policy: &'a Policy,
    expires: Duration,
    buffer: Vec<u8>,
}

impl Objects for Reader<'_> {
    fn read(&mut self, request: Request<'_>) -> Result<Object<'_>> {
        ensure!(
            request.repository == self.policy.repository
                && request.slug == self.policy.slug
                && request.expires_at == self.expires,
            "source request changed"
        );
        // Bound the JSON envelope separately from the exact raw object.
        let (kind, cap) = match request.kind {
            Kind::Commit => ("commits", 2 << 20),
            Kind::Tree => ("trees", 2 << 20),
            Kind::Blob => ("blobs", 4096 + 2 * request.max_bytes),
        };
        let (bytes, repo) = self.token.object(kind, request.oid, cap)?;
        self.buffer = objects::decode(&bytes, &request)?;
        Ok(Object {
            repository: repo.id,
            private: repo.private,
            body: &self.buffer,
        })
    }
}

/// Only for the opt-in synthetic repository check. Verify five pinned,
/// inert objects without an export, approved handle, or guest.
#[cfg(test)]
pub(in crate::review) fn probe(
    app: &crate::review::installation::Installation,
    account: &crate::review::authority::Policy,
    ids: [&str; 5],
) -> Result<()> {
    use super::{digest, git, sha256};
    use crate::ingress::elapsed;
    const PAGE: &str = "7378f5cab27efee1e623496b69209e26d2c7298b79e2b31261eaef87401a7505";
    let expires = elapsed()? + Duration::from_secs(60);
    ensure!(
        ids.iter().all(|v| digest(v, 40)),
        "expected fixture Git IDs"
    );
    let [_, _, root, sub, page] = ids;
    app.isolated().with_contents(
        account.account,
        account.repository,
        &account.slug,
        Window::after(Duration::from_secs(60))?,
        |access| {
            use Kind::{Blob, Commit, Tree};
            let read = |index: usize, kind, format: &str, limit| -> Result<Vec<u8>> {
                let request = Request {
                    repository: account.repository,
                    slug: &account.slug,
                    kind,
                    oid: ids[index],
                    expires_at: expires,
                    max_bytes: limit,
                };
                let (data, _) = access.object(format, request.oid, 512 << 10)?;
                let bytes = objects::decode(&data, &request)?;
                ensure!(
                    git::oid(kind, &bytes) == request.oid,
                    "fixture Git ID mismatch on object {index}"
                );
                Ok(bytes)
            };
            read(0, Commit, "commits", 128 << 10)?;
            let head = read(1, Commit, "commits", 128 << 10)?;
            ensure!(
                head.starts_with(format!("tree {root}\n").as_bytes()),
                "unexpected fixture tree"
            );
            let tree = read(2, Tree, "trees", 256 << 10)?;
            let link = |prefix: &[u8], id: &str| -> Result<Vec<u8>> {
                let mut bytes = prefix.to_vec();
                for offset in (0..40).step_by(2) {
                    bytes.push(u8::from_str_radix(&id[offset..offset + 2], 16)?);
                }
                Ok(bytes)
            };
            ensure!(
                tree.ends_with(&link(b"40000 preview\0", sub)?),
                "fixture directory mismatch"
            );
            ensure!(
                read(3, Tree, "trees", 4096)? == link(b"100644 index.html\0", page)?,
                "fixture page entry mismatch"
            );
            ensure!(
                sha256(&read(4, Blob, "blobs", 2048)?) == PAGE,
                "fixture page content mismatch"
            );
            Ok(())
        },
    )
}
