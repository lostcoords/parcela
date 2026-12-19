//! One repository and one narrowly scoped token per operation. No
//! credentials pass to the guest, GitHub reviewer or calling dashboard.
mod inbox;
#[cfg(test)]
pub(super) mod tests;
pub use inbox::Item;

use crate::review::authority::https::{
    Window,
    json::{Named, decode, object},
    valid_bearer,
};
use crate::review::authority::{
    Authority, Evidence, GitHub, Observer, Policy as Reviewer, Repository, https::Client,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rustls::{
    SignatureScheme,
    crypto::aws_lc_rs::sign::RsaSigningKey,
    pki_types::PrivateKeyDer,
    sign::{Signer, SigningKey},
};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;
use zeroize::Zeroizing;

const REQUEST: Duration = Duration::from_secs(5);
const UNAVAILABLE: &str = "installation unavailable";
const INVALID: &str = "invalid installation permissions";
const MAX_CONTROL: usize = 128 << 10;

/// The provider may still have an outstanding installation token. Retain
/// the operation for the operator without retaining its request or response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenIssue {
    Issuance,
    Revocation,
}

impl std::fmt::Display for TokenIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Issuance => "installation token issuance unconfirmed",
            Self::Revocation => "installation token revocation unconfirmed",
        })
    }
}

impl std::error::Error for TokenIssue {}

/// Provision the installation ID, access policy and private key independently
/// of any checkout. No environment, CLI credential or repository key lookup.
pub struct Installation {
    account: Uuid,
    repository: u64,
    slug: String,
    control: String,
    issuer: String,
    id: u64,
    client: Client,
    signer: Box<dyn Signer>,
}

/// Couple every installation read to the authority that owns the sessions.
/// No credential or project data can select the policy or the observer.
pub struct Bound<'a> {
    app: &'a Installation,
    observe: Box<dyn Fn(Evidence<'_>) + 'a>,
}

impl Installation {
    pub fn bind<'a, G: GitHub>(&'a self, authority: &'a Authority<G>) -> Result<Bound<'a>> {
        let policy = authority.policy();
        ensure!(
            self.account == policy.account
                && self.repository == policy.repository
                && self.slug == policy.slug
                && self.control == policy.control
                && self.issuer == policy.client_id,
            INVALID
        );
        Ok(Bound {
            app: self,
            observe: Box::new(|event| authority.observe(event)),
        })
    }

    #[cfg(test)]
    pub(super) fn isolated(&self) -> Bound<'_> {
        Bound {
            app: self,
            observe: Box::new(|_| {}),
        }
    }

    #[cfg(test)]
    pub(in crate::review) fn with_fixture(mut self, client: Client) -> Self {
        self.client = client;
        self
    }

    pub fn new(policy: &Reviewer, id: u64, key: PrivateKeyDer<'static>) -> Result<Self> {
        let key = Zeroizing::new(key);
        policy.validate(false)?;
        ensure!(
            id > 0 && id < (1 << 53) && policy.repository < (1 << 53),
            "invalid installation ID"
        );
        let signer = RsaSigningKey::new(&key)
            .ok()
            .and_then(|key| key.choose_scheme(&[SignatureScheme::RSA_PKCS1_SHA256]))
            .context("invalid installation signing key")?;
        Ok(Self {
            account: policy.account,
            repository: policy.repository,
            slug: policy.slug.clone(),
            issuer: policy.client_id.clone(),
            control: policy.control.clone(),
            id,
            client: Client::new()?,
            signer,
        })
    }

    fn jwt(&self) -> Result<Zeroizing<String>> {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        ensure!(now > 60, UNAVAILABLE);
        let claims = json!({"iss":self.issuer, "iat":now-60, "exp":now+120});
        let mut token = Zeroizing::new(format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#),
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims)?)
        ));
        let signature = self
            .signer
            .sign(token.as_bytes())
            .ok()
            .context(UNAVAILABLE)?;
        token.push('.');
        URL_SAFE_NO_PAD.encode_string(signature, &mut token);
        Ok(token)
    }

    fn verify(&self, access: &Access<'_>) -> Result<Repository> {
        let bytes = access.get("", MAX_CONTROL)?;
        let repository: Repository = decode(&bytes)?;
        ensure!(
            repository.matches(self.repository, &self.slug, access.observe)
                && repository.visibility.as_deref() == Some("private"),
            INVALID
        );
        Ok(repository)
    }
}

impl Bound<'_> {
    /// Even on invalid scope or a failed read, revoke before any result
    /// is returned. Never retry an ambiguous issuance or revocation.
    fn with_token<T>(
        &self,
        purpose: Purpose,
        window: Window,
        read: impl FnOnce(&Access<'_>) -> Result<T>,
    ) -> Result<T> {
        let body = serde_json::to_vec(&json!({
            "repository_ids":[self.app.repository],
            "permissions":{(purpose.name()):"read"}
        }))?;
        let response = Zeroizing::new(
            self.app
                .client
                .post(
                    &format!("/app/installations/{}/access_tokens", self.app.id),
                    &self.app.jwt()?,
                    body,
                    MAX_CONTROL,
                    window.capped(REQUEST)?,
                )
                .map_err(|_| TokenIssue::Issuance)?,
        );
        // Extract a unique handle separately so a grant with
        // incomplete scope evidence can still be revoked.
        #[derive(Deserialize)]
        struct Issued<'a> {
            token: &'a str,
        }
        let token = decode::<Issued>(&response)
            .map_err(|_| TokenIssue::Issuance)?
            .token;
        ensure!(
            token.len() <= 4096 && token.strip_prefix("ghs_").is_some_and(valid_bearer),
            TokenIssue::Issuance
        );
        let result: Result<T> = (|| {
            let grant: Grant = decode(&response).map_err(|_| anyhow::anyhow!(INVALID))?;
            grant.check(self.app, purpose, &self.observe)?;
            let access = Access {
                installation: self.app,
                observe: &self.observe,
                token,
                window: window.clone(),
            };
            self.app.verify(&access)?;
            let data = read(&access)?;
            if matches!(purpose, Purpose::Inbox) {
                self.app.verify(&access)?;
            }
            Ok(data)
        })();
        // Cleanup has a separate short budget, never an extension to consent.
        Window::after(Duration::from_secs(3))
            .and_then(|end| self.app.client.revoke(token, end))
            .map_err(|_| TokenIssue::Revocation)?;
        let result = result?;
        window.check()?;
        Ok(result)
    }

    pub(super) fn with_contents<T>(
        &self,
        account: Uuid,
        repository: u64,
        slug: &str,
        window: Window,
        read: impl FnOnce(&Access<'_>) -> Result<T>,
    ) -> Result<T> {
        ensure!(
            self.app.account == account
                && self.app.repository == repository
                && self.app.slug.eq_ignore_ascii_case(slug),
            INVALID
        );
        self.with_token(Purpose::Source, window, read)
    }
}

#[derive(Clone, Copy)]
enum Purpose {
    Inbox,
    Source,
}
impl Purpose {
    fn name(self) -> &'static str {
        match self {
            Self::Inbox => "pull_requests",
            Self::Source => "contents",
        }
    }
}

pub(super) struct Access<'a> {
    installation: &'a Installation,
    observe: Observer<'a>,
    token: &'a str,
    window: Window,
}

impl Access<'_> {
    fn get(&self, suffix: &str, cap: usize) -> Result<Vec<u8>> {
        self.installation.client.get(
            &format!("/repos/{}{suffix}", self.installation.slug),
            self.token,
            cap,
            self.window.capped(REQUEST)?,
        )
    }

    pub(super) fn object(&self, kind: &str, id: &str, cap: usize) -> Result<(Vec<u8>, Repository)> {
        let data = self.get(&format!("/git/{kind}/{id}"), cap)?;
        // Git object responses do not carry visibility. Verify it with
        // the same token before the parser can use any returned bytes.
        let repo = self.installation.verify(self)?;
        Ok((data, repo))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permissions {
    contents: Option<String>,
    metadata: String,
    pull_requests: Option<String>,
}

#[derive(Deserialize)]
struct Grant {
    #[serde(deserialize_with = "object")]
    permissions: Permissions,
    repositories: [Named<Repository>; 1],
    expires_at: String,
    repository_selection: Option<String>,
}

impl Grant {
    fn check(self, app: &Installation, purpose: Purpose, observe: Observer<'_>) -> Result<()> {
        ensure!(
            self.repositories[0]
                .0
                .matches(app.repository, &app.slug, observe),
            INVALID
        );
        let expires = OffsetDateTime::parse(&self.expires_at, &Rfc3339)
            .ok()
            .context(INVALID)?;
        let duration = (expires - OffsetDateTime::now_utc()).whole_seconds();
        let permissions = self.permissions;
        let read = match purpose {
            Purpose::Inbox => (None, Some("read")),
            Purpose::Source => (Some("read"), None),
        };
        ensure!(
            permissions.metadata == "read"
                && (
                    permissions.contents.as_deref(),
                    permissions.pull_requests.as_deref()
                ) == read
                && self.repository_selection.is_none_or(|v| v == "selected")
                && (1..=3660).contains(&duration),
            INVALID
        );
        Ok(())
    }
}
