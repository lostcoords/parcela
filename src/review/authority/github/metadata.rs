//! A listing can withdraw a decision. Only a full reviewer check can renew it.
//! Share the negative evidence rules across both authenticated clients.
use super::{Evidence, Observer, Pull, digest, safe_id};
use crate::review::authority::https::json::{Named, object};
use anyhow::{Result, ensure};
use serde::Deserialize;

const INVALID: &str = "GitHub metadata unavailable";

#[derive(Deserialize)]
pub(in crate::review) struct Repository {
    pub id: u64,
    pub full_name: String,
    pub private: bool,
    pub visibility: Option<String>,
    pub default_branch: Option<String>,
}

impl Repository {
    /// Nested GitHub objects may omit visibility and default_branch.
    /// A contradictory value is decisive regardless of where it arrived.
    pub fn matches(&self, id: u64, slug: &str, observe: Observer<'_>) -> bool {
        if self.id != id
            || !self.full_name.eq_ignore_ascii_case(slug)
            || !self.private
            || self.visibility.as_deref().is_some_and(|v| v != "private")
        {
            observe(Evidence::RepositoryLost);
            return false;
        }
        if let Some(branch) = &self.default_branch {
            observe(Evidence::DefaultBranch(branch));
        }
        true
    }
}

#[derive(Deserialize)]
struct Principal {
    id: u64,
}

#[derive(Deserialize)]
struct Revision {
    repo: Option<Named<Repository>>,
    sha: String,
    #[serde(rename = "ref")]
    branch: String,
}

#[derive(Deserialize)]
pub(in crate::review) struct PullRequest {
    id: u64,
    number: u64,
    title: Option<String>,
    #[serde(deserialize_with = "object")]
    user: Principal,
    state: String,
    draft: bool,
    #[serde(deserialize_with = "object")]
    head: Revision,
    #[serde(deserialize_with = "object")]
    base: Revision,
}

impl PullRequest {
    pub fn observe(
        self,
        repository: u64,
        slug: &str,
        observe: Observer<'_>,
    ) -> Result<(Pull, Option<String>)> {
        // A different head repository is an ordinary fork. A changed
        // base or contradictory evidence for our own repository is not.
        ensure!(
            self.base
                .repo
                .is_some_and(|repo| repo.0.matches(repository, slug, observe)),
            INVALID
        );
        let head = match self.head.repo {
            None => 0, // Deleted fork. The inbox still links to GitHub.
            Some(Named(repo)) => {
                ensure!(
                    repo.id != repository || repo.matches(repository, slug, observe),
                    INVALID
                );
                repo.id
            }
        };
        let pull = Pull {
            id: self.id,
            number: self.number,
            author: self.user.id,
            open: self.state == "open",
            draft: self.draft,
            head_repository: head,
            base_repository: repository,
            base_branch: self.base.branch,
            head: self.head.sha,
            base: self.base.sha,
            reviews: Vec::new(),
            complete: false,
        };
        observe(Evidence::Pull(&pull));
        ensure!(
            [pull.id, pull.number, pull.author].into_iter().all(safe_id)
                && matches!(self.state.as_str(), "open" | "closed")
                && digest(&pull.head, 40)
                && digest(&pull.base, 40),
            INVALID
        );
        Ok((pull, self.title))
    }
}
