//! Explicit, noninteractive check for a disposable private repository.
//! Installation metadata cannot establish reviewer authority or launch consent.
use super::super::{digest, safe_id};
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
    #[serde(default, deserialize_with = "approved_pull")]
    approved: Option<ApprovedPull>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovedPull {
    pull: u64,
    pull_id: u64,
    author: u64,
    reviewer: u64,
    review_id: u64,
    head: String,
}

// Only absence selects the original single-PR check.
fn approved_pull<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<ApprovedPull>, D::Error> {
    https::json::object(de).map(Some)
}

impl Fixture {
    fn decode(bytes: &[u8]) -> Result<Self> {
        let f: Self = response::decode(bytes)?;
        ensure!(
            f.synthetic
                && f.slug
                    .split_once('/')
                    .and_then(|(_, name)| name.strip_prefix("parcela-private-review-fixture-"))
                    .is_some_and(|suffix| !suffix.is_empty())
                && [f.repository, f.pull, f.author].into_iter().all(safe_id)
                && [&f.base, &f.head, &f.root, &f.preview, &f.page]
                    .into_iter()
                    .all(|id| digest(id, 40)),
            "only explicit synthetic fixtures are supported"
        );
        if let Some(a) = &f.approved {
            ensure!(
                [a.pull, a.pull_id, a.author, a.review_id]
                    .into_iter()
                    .all(safe_id)
                    && a.pull != f.pull
                    && a.reviewer == f.author
                    && a.author != a.reviewer
                    && digest(&a.head, 40)
                    && a.head != f.head
                    && a.head != f.base,
                "expected an independently authored fixture PR"
            );
        }
        Ok(f)
    }

    fn policy(&self, client_id: String) -> Policy {
        let mut policy = Policy {
            account: Uuid::new_v4(),
            repository: self.repository,
            slug: self.slug.clone(),
            client_id,
            control: "review.parcela.test".into(),
            authors: [self.author].into(),
            reviewers: [self.author].into(),
        };
        if let Some(a) = &self.approved {
            policy.authors.insert(a.author);
        }
        policy
    }

    fn check_inbox(&self, items: &[installation::Item]) -> Result<()> {
        let linked = |number| {
            items
                .iter()
                .any(|i| i.number == number && i.review.is_some())
        };
        ensure!(
            items.len() == 1 + usize::from(self.approved.is_some())
                && linked(self.pull)
                && self.approved.as_ref().is_none_or(|a| linked(a.pull)),
            "unexpected fixture inbox"
        );
        Ok(())
    }
}

fn inputs() -> Inputs {
    Inputs {
        scope: "private-fixture".into(),
        image: "a".repeat(64),
    }
}

impl ApprovedPull {
    fn check_metadata(&self, policy: &Policy, base: &str, pull: &Pull) -> Result<()> {
        let details = policy.details(pull, self.pull, "main", self.reviewer, &inputs())?;
        ensure!(
            details.pull_id == self.pull_id
                && details.author == self.author
                && details.base == base
                && details.head == self.head
                && details.review_id == self.review_id,
            "private approval metadata changed"
        );
        Ok(())
    }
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
    let f = Fixture::decode(&read("github-fixture.json")?)?;
    let registration: Registration = response::decode(&read("app.json")?)?;
    let id = std::str::from_utf8(&read("installation.id")?)?
        .trim()
        .parse()?;
    let key = PrivateKeyDer::from_pem_slice(&read("github.pem")?)
        .map_err(|_| anyhow::anyhow!("fixture App key unavailable"))?;
    let policy = f.policy(registration.client_id);
    let app = Installation::new(&policy, id, key)?;
    let items = app
        .isolated()
        .inbox(policy.account)
        .context("private fixture listing")?;
    f.check_inbox(&items)?;
    eprintln!("PASS private fixture listing and read-only inbox token revocation");
    let read_pull = |number| {
        let (pr, reviews) =
            installation::tests::observation(&app, number).context("private PR evidence")?;
        observation(
            f.repository,
            &policy.slug,
            number,
            response::decode(&pr)?,
            &|_| {},
            || Ok(reviews),
        )
    };
    let pull = read_pull(f.pull)?;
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
    ensure!(
        policy
            .details(&pull, f.pull, "main", f.author, &inputs())
            .is_err(),
        "self review accepted"
    );
    eprintln!("PASS exact private PR revisions, unreviewed author ineligible and token revoked");
    let probe = |head: &str| {
        source::probe(&app, &policy, [&f.base, head, &f.root, &f.preview, &f.page])
            .context("inert Git object check")
    };
    probe(&f.head)?;
    if let Some(a) = &f.approved {
        a.check_metadata(&policy, &f.base, &read_pull(a.pull)?)?;
        probe(&a.head)?;
        eprintln!(
            "PASS independent approval metadata and token revocation, reviewer access untested"
        );
    }
    eprintln!("PASS pinned Git objects and contents-only token revocation");
    Ok(())
}

fn record() -> serde_json::Value {
    serde_json::json!({
        "synthetic": true, "slug": "team/parcela-private-review-fixture-97",
        "repository": 19, "author": 7, "pull": 1,
        "base": "b".repeat(40), "head": "a".repeat(40), "root": "c".repeat(40),
        "preview": "d".repeat(40), "page": "e".repeat(40),
        "approved": {
            "pull": 2, "pull_id": 99, "author": 5,
            "reviewer": 7, "review_id": 91, "head": "f".repeat(40)
        }
    })
}

#[test]
fn only_the_pinned_fixture_pulls_may_be_open() -> Result<()> {
    use serde_json::json;
    let decode = |value: &serde_json::Value| Fixture::decode(value.to_string().as_bytes());
    let item = |number| installation::Item {
        number,
        title: String::new(),
        draft: false,
        github: String::new(),
        review: Some("link".into()),
    };
    let mut value = record();
    let f = decode(&value)?;
    f.check_inbox(&[item(2), item(1)])?;
    assert!(f.check_inbox(&[item(1)]).is_err());
    assert!(f.check_inbox(&[item(1), item(3)]).is_err());
    assert!(f.check_inbox(&[item(1), item(2), item(3)]).is_err());
    for (field, bad) in [
        ("pull", json!(1)),
        ("author", json!(7)),
        ("reviewer", json!(8)),
        ("review_id", json!(0)),
        ("pull_id", json!(1_u64 << 53)),
        ("head", json!("a".repeat(40))),
        ("slug", json!("other/repository")),
    ] {
        let mut changed = value.clone();
        changed["approved"][field] = bad;
        assert!(decode(&changed).is_err(), "{field}");
    }
    value["approved"] = json!(null);
    assert!(decode(&value).is_err());
    value.as_object_mut().unwrap().remove("approved");
    let single = decode(&value)?;
    single.check_inbox(&[item(1)])?;
    assert!(single.check_inbox(&[item(1), item(2)]).is_err());
    Ok(())
}

#[test]
fn only_the_pinned_reviewers_latest_exact_approval_matches() -> Result<()> {
    use super::super::Review;
    let f = Fixture::decode(record().to_string().as_bytes())?;
    let policy = f.policy("ExampleApp".into());
    let pinned = f.approved.as_ref().unwrap();
    let approval = || Review {
        id: 91,
        actor: 7,
        state: "APPROVED".into(),
        commit: "f".repeat(40),
    };
    let pull = || Pull {
        id: 99,
        number: 2,
        author: 5,
        open: true,
        draft: false,
        head_repository: 19,
        base_repository: 19,
        base_branch: "main".into(),
        head: "f".repeat(40),
        base: "b".repeat(40),
        reviews: vec![approval()],
        complete: true,
    };
    let check = |p: &Pull| pinned.check_metadata(&policy, &f.base, p);
    check(&pull())?;
    let changes: &[fn(&mut Pull)] = &[
        |p| p.author = 7,
        |p| p.id += 1,
        |p| p.base = "a".repeat(40),
        |p| {
            p.head = "a".repeat(40);
            p.reviews[0].commit = p.head.clone();
        },
        |p| p.reviews[0].actor = 8,
        |p| p.reviews[0].commit = "a".repeat(40),
        |p| p.reviews[0].state = "DISMISSED".into(),
        |p| p.reviews.clear(),
    ];
    for change in changes {
        let mut changed = pull();
        change(&mut changed);
        assert!(check(&changed).is_err());
    }
    let mut later = pull();
    later.reviews.push(Review {
        id: 92,
        ..approval()
    });
    assert!(check(&later).is_err());
    later.reviews[1].state = "CHANGES_REQUESTED".into();
    assert!(check(&later).is_err());
    later.reviews[1].actor = 8;
    check(&later)
}
