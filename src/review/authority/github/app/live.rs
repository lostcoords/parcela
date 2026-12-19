//! Explicit, noninteractive check for a disposable private repository.
//! No signed-in reviewer, policy grant, approval, export or execution.
use super::*;
use crate::{
    review::{
        authority::Inputs,
        installation::{self, Installation},
        source,
    },
    state::private,
};
use anyhow::Context;
use rustls::pki_types::{PrivateKeyDer, pem::PemObject};
use serde::Deserialize;
use std::{io::Read, path::PathBuf};

#[derive(Deserialize)]
struct Registration {
    client_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    synthetic: bool,
    repository: u64,
    slug: String,
    author: u64,
    pull: u64,
    base: String,
    head: String,
    root: String,
    preview: String,
    page: String,
}

#[test]
#[ignore = "requires the dedicated one-repository test App and consented private fixture"]
fn private_github_fixture() -> Result<()> {
    let dir = PathBuf::from(
        std::env::var_os("PARCELA_TEST_REVIEW_INSTALLATION")
            .context("supply a fixture directory")?,
    );
    ensure!(
        dir.is_absolute() && dir.canonicalize()? == dir,
        "expected physical path"
    );
    let read = |name: &str| -> Result<Zeroizing<Vec<u8>>> {
        let mut data = Zeroizing::new(Vec::new());
        private::credential(&dir.join(name))?
            .take(16385)
            .read_to_end(&mut data)?;
        ensure!((1..=16384).contains(&data.len()), "invalid fixture file");
        Ok(data)
    };
    let f: Fixture = response::decode(&read("github-fixture.json")?)?;
    ensure!(
        f.synthetic
            && f.slug
                .split_once('/')
                .is_some_and(|(_, name)| name.starts_with("parcela-private-review-fixture-"))
            && crate::review::authority::github::safe_id(f.pull)
            && crate::review::authority::github::safe_id(f.author),
        "only explicit synthetic fixtures are supported"
    );
    let registration: Registration = response::decode(&read("app.json")?)?;
    let id = std::str::from_utf8(&read("installation.id")?)?
        .trim()
        .parse()?;
    let key = PrivateKeyDer::from_pem_slice(&read("github.pem")?)
        .map_err(|_| anyhow::anyhow!("fixture App key unavailable"))?;
    let policy = Policy {
        account: Uuid::new_v4(),
        repository: f.repository,
        slug: f.slug,
        client_id: registration.client_id,
        control: "review.parcela.test".into(),
        authors: [f.author].into(),
        reviewers: [f.author].into(),
    };
    let app = Installation::new(&policy, id, key)?;
    let items = app
        .isolated()
        .inbox(policy.account)
        .context("private fixture listing")?;
    ensure!(
        items.len() == 1 && items[0].number == f.pull && items[0].review.is_some(),
        "unexpected fixture inbox"
    );
    eprintln!("PASS one private fixture PR and read-only inbox token revocation");
    let (pr, reviews) =
        installation::tests::observation(&app, f.pull).context("private PR evidence")?;
    let pull = observation(
        f.repository,
        &policy.slug,
        f.pull,
        response::decode(&pr)?,
        &|_| {},
        || Ok(reviews),
    )?;
    ensure!(
        pull.open
            && !pull.draft
            && pull.author == f.author
            && pull.reviews.is_empty()
            && pull.base_branch == "main"
            && pull.base == f.base
            && pull.head == f.head,
        "expected the pinned unapproved PR"
    );
    let inputs = Inputs {
        scope: "private-fixture".into(),
        image: "a".repeat(64),
    };
    ensure!(
        policy
            .details(&pull, f.pull, "main", f.author, &inputs)
            .is_err(),
        "self review accepted"
    );
    eprintln!("PASS exact private PR revisions, unreviewed author ineligible and token revoked");
    source::probe(
        &app,
        &policy,
        [&f.base, &f.head, &f.root, &f.preview, &f.page],
    )
    .context("inert Git object check")?;
    eprintln!("PASS pinned Git objects and contents-only token revocation");
    Ok(())
}
