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
use crate::review::authority::{Policy as Reviewer, https::Client};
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
const UNCONFIRMED: &str = "installation token revocation unconfirmed";
const MAX_CONTROL: usize = 128 << 10;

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

impl Installation {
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
            repository.matches(self) && repository.visibility.as_deref() == Some("private"),
            INVALID
        );
        Ok(repository)
    }

    /// Even on invalid scope or a failed read, revoke before any result
    /// is returned. Never retry an ambiguous issuance or revocation.
    fn with_token<T>(
        &self,
        purpose: Purpose,
        window: Window,
        read: impl FnOnce(&Access<'_>) -> Result<T>,
    ) -> Result<T> {
        const UNCERTAIN: &str = "installation token issuance unconfirmed";
        let body = serde_json::to_vec(&json!({
            "repository_ids":[self.repository],
            "permissions":{(purpose.name()):"read"}
        }))?;
        let response = Zeroizing::new(
            self.client
                .post(
                    &format!("/app/installations/{}/access_tokens", self.id),
                    &self.jwt()?,
                    body,
                    MAX_CONTROL,
                    window.capped(REQUEST)?,
                )
                .map_err(|_| anyhow::anyhow!(UNCERTAIN))?,
        );
        // Extract a unique handle separately so a grant with
        // incomplete scope evidence can still be revoked.
        #[derive(Deserialize)]
        struct Issued<'a> {
            token: &'a str,
        }
        let token = decode::<Issued>(&response)
            .map_err(|_| anyhow::anyhow!(UNCERTAIN))?
            .token;
        ensure!(
            token.len() <= 4096 && token.strip_prefix("ghs_").is_some_and(valid_bearer),
            UNCERTAIN
        );
        let result: Result<T> = (|| {
            let grant: Grant = decode(&response).map_err(|_| anyhow::anyhow!(INVALID))?;
            grant.check(self, purpose)?;
            let access = Access {
                installation: self,
                token,
                window: window.clone(),
            };
            self.verify(&access)?;
            let data = read(&access)?;
            if matches!(purpose, Purpose::Inbox) {
                self.verify(&access)?;
            }
            Ok(data)
        })();
        // Cleanup has a separate short budget, never an extension to consent.
        Window::after(Duration::from_secs(3))
            .and_then(|end| self.client.revoke(token, end))
            .map_err(|_| anyhow::anyhow!(UNCONFIRMED))?;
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
            self.account == account
                && self.repository == repository
                && self.slug.eq_ignore_ascii_case(slug),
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
pub(super) struct Repository {
    pub(super) id: u64,
    full_name: String,
    pub(super) private: bool,
    visibility: Option<String>,
}
impl Repository {
    fn matches(&self, installation: &Installation) -> bool {
        self.private
            && self.id == installation.repository
            && self.full_name.eq_ignore_ascii_case(&installation.slug)
            && self.visibility.as_ref().is_none_or(|v| v == "private")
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
    fn check(self, app: &Installation, purpose: Purpose) -> Result<()> {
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
                && self.repositories[0].0.matches(app)
                && self.repository_selection.is_none_or(|v| v == "selected")
                && (1..=3660).contains(&duration),
            INVALID
        );
        Ok(())
    }
}
