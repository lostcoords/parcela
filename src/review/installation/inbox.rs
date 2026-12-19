//! Read-only discovery. No review decision, VM or source capability.
use super::{Bound, Named, Purpose, Window};
use crate::review::authority::PullRequest;
use anyhow::{Result, ensure};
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

impl Bound<'_> {
    /// Call after an explicit refresh from the enrolled account. A link
    /// to the control site grants neither access nor permission to launch.
    pub fn inbox(&self, account: Uuid) -> Result<Vec<Item>> {
        ensure!(account == self.app.account, "review account mismatch");
        self.with_token(
            Purpose::Inbox,
            Window::after(Duration::from_secs(15))?,
            |permit| {
                let data = permit.get("/pulls?state=open&per_page=100", 8 << 20)?;
                let entries: Vec<Named<PullRequest>> =
                    serde_json::from_slice(&data).map_err(|_| anyhow::anyhow!(INVALID))?;
                ensure!(entries.len() <= 100, INVALID);
                let mut seen = BTreeSet::new();
                entries
                    .into_iter()
                    .map(|Named(item)| {
                        let (pull, title) =
                            item.observe(self.app.repository, &self.app.slug, &self.observe)?;
                        let number = pull.number;
                        let title = title.ok_or_else(|| anyhow::anyhow!(INVALID))?;
                        ensure!(
                            seen.insert(number)
                                && pull.open
                                && (1..=1024).contains(&title.len())
                                && !title.chars().any(char::is_control),
                            INVALID
                        );
                        let local = pull.head_repository == self.app.repository;
                        let path = format!("/{}/pull/{number}", self.app.slug);
                        Ok(Item {
                            number,
                            title,
                            draft: pull.draft,
                            github: format!("https://github.com{path}"),
                            review: (local && !pull.draft)
                                .then(|| format!("https://{}{path}", self.app.control)),
                        })
                    })
                    .collect()
            },
        )
    }
}
