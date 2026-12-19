//! Read-only discovery. No review decision, VM or source capability.
use super::{Installation, Named, Purpose, Repository, Window, object};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::{collections::BTreeSet, time::Duration};
use uuid::Uuid;

const INVALID: &str = "incomplete private review inbox";

/// Treat the title as plain, untrusted text. The URLs are derived locally
/// from the pinned origin, repository and pull number.
pub struct Item {
    pub number: u64,
    pub title: String,
    pub draft: bool,
    pub github: String,
    pub review: Option<String>,
}

#[derive(Deserialize)]
struct Entry {
    number: u64,
    state: String,
    title: String,
    draft: bool,
    #[serde(deserialize_with = "object")]
    base: Branch,
    #[serde(deserialize_with = "object")]
    head: Branch,
}
#[derive(Deserialize)]
struct Branch {
    repo: Option<Named<Repository>>,
}
impl Installation {
    /// Call after an explicit refresh from the enrolled account. A link
    /// to the control site grants neither access nor permission to launch.
    pub fn inbox(&self, account: Uuid) -> Result<Vec<Item>> {
        ensure!(account == self.account, "review account mismatch");
        self.with_token(
            Purpose::Inbox,
            Window::after(Duration::from_secs(15))?,
            |permit| {
                let data = permit.get("/pulls?state=open&per_page=100", 8 << 20)?;
                let entries: Vec<Named<Entry>> =
                    serde_json::from_slice(&data).map_err(|_| anyhow::anyhow!(INVALID))?;
                ensure!(entries.len() <= 100, INVALID);
                let mut seen = BTreeSet::new();
                entries
                    .into_iter()
                    .map(|Named(item)| {
                        let number = item.number;
                        ensure!(
                            number > 0
                                && number < (1 << 53)
                                && seen.insert(number)
                                && item.state == "open"
                                && item.base.repo.is_some_and(|repo| repo.0.matches(self))
                                && (1..=1024).contains(&item.title.len())
                                && !item.title.chars().any(char::is_control),
                            INVALID
                        );
                        let local = item.head.repo.is_some_and(|repo| repo.0.matches(self));
                        let path = format!("/{}/pull/{number}", self.slug);
                        Ok(Item {
                            number,
                            title: item.title,
                            draft: item.draft,
                            github: format!("https://github.com{path}"),
                            review: (local && !item.draft)
                                .then(|| format!("https://{}{path}", self.control)),
                        })
                    })
                    .collect()
            },
        )
    }
}
