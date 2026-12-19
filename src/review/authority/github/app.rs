//! GitHub App web flow and read-only reviewer metadata. Only the trusted
//! review service can construct the opaque user handle.
#[cfg(test)]
mod live;
mod response;
#[cfg(test)]
mod tests;

use super::{Access, Evidence, Exchange, GitHub, Observer, Policy, Pull, segment};
use crate::{ingress::elapsed, review::authority::https};
use anyhow::{Result, ensure};
use response::{Identity, Permission, PullRequest, Repository};
use serde::de::DeserializeOwned;
use std::time::{Duration, Instant};
use uuid::Uuid;
use zeroize::Zeroizing;

// Access and pull together fit inside the 20-second reviewer lease. Each
// group shares one absolute deadline, including all response processing.
const BUDGET: Duration = Duration::from_secs(9);
const UNAVAILABLE: &str = "GitHub metadata unavailable";

/// One immutable App registration and private repository per control site.
/// Construct outside the edge, using a secret from the trusted operator.
pub struct GitHubApp {
    client: https::Client,
    id: Uuid,
    client_id: String,
    secret: Zeroizing<String>,
    redirect: String,
    repository: u64,
    slug: String,
}

/// In-memory only, bound to the App instance which exchanged the code.
pub struct GitHubUser {
    app: Uuid,
    token: Zeroizing<String>,
}

impl GitHubApp {
    pub fn new(policy: &Policy, client_secret: String) -> Result<Self> {
        let secret = Zeroizing::new(client_secret);
        policy.validate(false)?;
        ensure!(super::safe_id(policy.repository), "invalid repository ID");
        ensure!(
            (1..=1024).contains(&secret.len()) && secret.bytes().all(|b| b.is_ascii_graphic()),
            "invalid GitHub App credential"
        );
        Ok(Self {
            client: https::Client::new()?,
            id: Uuid::new_v4(),
            client_id: policy.client_id.clone(),
            secret,
            redirect: format!("https://{}/github/callback", policy.control),
            repository: policy.repository,
            slug: policy.slug.clone(),
        })
    }

    fn reader<'a>(&'a self, user: &'a GitHubUser, slug: &str) -> Result<Reader<'a>> {
        ensure!(user.app == self.id && slug == self.slug, UNAVAILABLE);
        Ok(Reader {
            client: &self.client,
            bearer: &user.token,
            end: Deadline::start()?,
        })
    }
}

struct Deadline {
    instant: Instant,
    boot: Duration,
}

impl Deadline {
    fn start() -> Result<Self> {
        Ok(Self {
            instant: Instant::now() + BUDGET,
            boot: elapsed()? + BUDGET,
        })
    }

    fn check(&self) -> Result<Instant> {
        let now = Instant::now();
        let remaining = self.boot.saturating_sub(elapsed()?);
        ensure!(now < self.instant && !remaining.is_zero(), UNAVAILABLE);
        Ok(self.instant.min(now + remaining))
    }
}

struct Reader<'a> {
    client: &'a https::Client,
    bearer: &'a str,
    end: Deadline,
}

impl Reader<'_> {
    fn get<T: DeserializeOwned>(&self, path: &str, limit: usize) -> Result<T> {
        let body = self
            .client
            .get(path, self.bearer, limit, self.end.check()?)?;
        let value = response::decode(&body)?;
        self.end.check()?;
        Ok(value)
    }
}

// Match GitHub's web flow. Put all credentials in a single POST body,
// never in a URL or in the authorization header sent to the REST API.
fn grant_form(fields: [(&str, &str); 6]) -> Vec<u8> {
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut form = Vec::with_capacity(8192);
    for (name, value) in fields {
        if !form.is_empty() {
            form.push(b'&');
        }
        form.extend_from_slice(name.as_bytes());
        form.push(b'=');
        for byte in value.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                form.push(byte);
            } else {
                form.extend_from_slice(&[
                    b'%',
                    HEX[(byte / 16) as usize],
                    HEX[(byte % 16) as usize],
                ]);
            }
        }
    }
    form
}

impl GitHub for GitHubApp {
    type User = GitHubUser;

    fn exchange(&self, request: Exchange<'_>) -> Result<Self::User> {
        let end = Deadline::start()?;
        let url_safe = |s: &str| {
            s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        };
        ensure!(
            request.client_id == self.client_id
                && request.redirect_uri == self.redirect
                && request.repository_id == self.repository
                && (1..=128).contains(&request.code.len())
                && url_safe(request.code)
                && request.code_verifier.len() == 43
                && url_safe(request.code_verifier),
            "invalid GitHub exchange"
        );
        let form = grant_form([
            ("client_id", self.client_id.as_str()),
            ("client_secret", self.secret.as_str()),
            ("code", request.code),
            ("code_verifier", request.code_verifier),
            ("redirect_uri", self.redirect.as_str()),
            ("repository_id", &self.repository.to_string()),
        ]);
        let body = Zeroizing::new(self.client.exchange(form, end.check()?)?);
        let token = response::user_token(&body)?;
        end.check()?;
        Ok(GitHubUser {
            app: self.id,
            token,
        })
    }

    fn access(&self, user: &Self::User, slug: &str, observe: Observer<'_>) -> Result<Access> {
        let api = self.reader(user, slug)?;
        let actor: Identity = api.get("/user", 32 * 1024)?;
        ensure!(segment(&actor.login), UNAVAILABLE);
        let repo: Repository = api.get(&format!("/repos/{slug}"), 128 * 1024)?;
        // GitHub can ignore repository_id during OAuth. Check this before
        // looking up the collaborator, even for a valid user token.
        if repo.id != self.repository
            || !repo.full_name.eq_ignore_ascii_case(slug)
            || !repo.private
            || repo.visibility != "private"
        {
            observe(Evidence::RepositoryLost);
            anyhow::bail!(UNAVAILABLE);
        }
        observe(Evidence::DefaultBranch(&repo.default_branch));
        let permission: Permission = api.get(
            &format!("/repos/{slug}/collaborators/{}/permission", actor.login),
            32 * 1024,
        )?;
        if permission.user.id != actor.id
            || !permission.user.login.eq_ignore_ascii_case(&actor.login)
            || !matches!(
                (
                    permission.role_name.as_str(),
                    permission.permission.as_str()
                ),
                ("admin", "admin") | ("maintain", "write")
            )
        {
            observe(Evidence::ReviewerLost(actor.id));
            anyhow::bail!(UNAVAILABLE);
        }
        Ok(Access {
            actor: actor.id,
            permission_user: permission.user.id,
            role_name: permission.role_name,
            repository: repo.id,
            slug: repo.full_name,
            private: repo.private,
            default_branch: repo.default_branch,
        })
    }

    fn pull(
        &self,
        user: &Self::User,
        slug: &str,
        number: u64,
        observe: Observer<'_>,
    ) -> Result<Pull> {
        let api = self.reader(user, slug)?;
        let path = format!("/repos/{slug}/pulls/{number}");
        let pr: PullRequest = api.get(&path, 1024 * 1024)?;
        let pull = observation(self.repository, slug, number, pr, observe, || {
            api.client.get(
                &format!("{path}/reviews?per_page=100"),
                api.bearer,
                8 * 1024 * 1024,
                api.end.check()?,
            )
        })?;
        api.end.check()?;
        Ok(pull)
    }
}

fn observation(
    repository: u64,
    slug: &str,
    number: u64,
    pr: PullRequest,
    observe: Observer<'_>,
    read: impl FnOnce() -> Result<Vec<u8>>,
) -> Result<Pull> {
    let path = format!("/repos/{slug}/pulls/{number}");
    ensure!(
        pr.number == number
            && matches!(pr.state.as_str(), "open" | "closed")
            && [&pr.head, &pr.base].iter().all(|rev| {
                rev.repo.id == repository
                    && rev.repo.private
                    && rev.repo.full_name.eq_ignore_ascii_case(slug)
                    && super::digest(&rev.sha, 40)
            }),
        UNAVAILABLE
    );
    let mut pull = Pull {
        id: pr.id,
        number: pr.number,
        author: pr.user.id,
        open: pr.state == "open",
        draft: pr.draft,
        head_repository: pr.head.repo.id,
        base_repository: pr.base.repo.id,
        base_branch: pr.base.branch,
        head: pr.head.sha,
        base: pr.base.sha,
        reviews: Vec::new(),
        complete: false,
    };
    observe(Evidence::Pull(&pull));
    pull.reviews = response::reviews(&read()?, &format!("https://api.github.com{path}"))?;
    pull.complete = true;
    Ok(pull)
}
