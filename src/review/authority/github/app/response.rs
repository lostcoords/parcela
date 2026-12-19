//! Deserialize only the metadata the policy needs. A typed struct rejects
//! duplicate fields, but Serde normally accepts positional arrays too. Require
//! a named object at every relevant level, including each review.
use super::UNAVAILABLE;
use crate::review::authority::{
    Review,
    github::{digest, safe_id},
    https::valid_bearer,
};
use anyhow::{Result, ensure};
use serde::{
    Deserialize, Deserializer,
    de::{Error, MapAccess, SeqAccess, Visitor, value::MapAccessDeserializer},
};
use std::{collections::BTreeSet, fmt, marker::PhantomData};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use zeroize::Zeroizing;

fn object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<T, D::Error> {
    struct Fields<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Fields<T> {
        type Value = T;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("GitHub object")
        }
        fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }
    de.deserialize_map(Fields(PhantomData))
}

pub(super) fn decode<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> Result<T> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let value = object(&mut de).map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    de.end().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    Ok(value)
}

pub(super) fn user_token(bytes: &[u8]) -> Result<Zeroizing<String>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Token<'a> {
        access_token: &'a str,
        token_type: &'a str,
        scope: &'a str,
        expires_in: Option<u64>,
        refresh_token: Option<&'a str>,
        refresh_token_expires_in: Option<u64>,
    }
    let valid = |value: &str, prefix: &str| {
        value.len() <= 4096 && value.strip_prefix(prefix).is_some_and(valid_bearer)
    };
    let token: Token<'_> = decode(bytes)?;
    ensure!(
        token.token_type == "bearer"
            && token.scope.is_empty()
            && valid(token.access_token, "ghu_")
            && match (
                token.expires_in,
                token.refresh_token,
                token.refresh_token_expires_in
            ) {
                (None, None, None) => true,
                (Some(1..), Some(refresh), Some(1..)) => valid(refresh, "ghr_"),
                _ => false,
            },
        UNAVAILABLE
    );
    Ok(Zeroizing::new(token.access_token.to_owned()))
}

fn id<'de, D: Deserializer<'de>>(de: D) -> Result<u64, D::Error> {
    let value = u64::deserialize(de)?;
    if !safe_id(value) {
        return Err(D::Error::custom(UNAVAILABLE));
    }
    Ok(value)
}

#[derive(Deserialize)]
pub(super) struct Identity {
    #[serde(deserialize_with = "id")]
    pub id: u64,
    pub login: String,
}

#[derive(Deserialize)]
pub(super) struct Permission {
    #[serde(deserialize_with = "object")]
    pub user: Identity,
    pub role_name: String,
    pub permission: String,
}

#[derive(Deserialize)]
pub(super) struct Repository {
    #[serde(deserialize_with = "id")]
    pub id: u64,
    pub full_name: String,
    pub private: bool,
    pub visibility: String,
    pub default_branch: String,
}

#[derive(Deserialize)]
pub(super) struct Principal {
    #[serde(deserialize_with = "id")]
    pub id: u64,
}

#[derive(Deserialize)]
pub(super) struct PullRepository {
    #[serde(deserialize_with = "id")]
    pub id: u64,
    pub full_name: String,
    pub private: bool,
}

#[derive(Deserialize)]
pub(super) struct Revision {
    #[serde(deserialize_with = "object")]
    pub repo: PullRepository,
    pub sha: String,
    #[serde(rename = "ref")]
    pub branch: String,
}

#[derive(Deserialize)]
pub(super) struct PullRequest {
    #[serde(deserialize_with = "id")]
    pub id: u64,
    pub number: u64,
    #[serde(deserialize_with = "object")]
    pub user: Principal,
    pub state: String,
    pub draft: bool,
    #[serde(deserialize_with = "object")]
    pub head: Revision,
    #[serde(deserialize_with = "object")]
    pub base: Revision,
}

#[derive(Deserialize)]
struct Record {
    #[serde(deserialize_with = "id")]
    id: u64,
    #[serde(deserialize_with = "object")]
    user: Principal,
    state: String,
    commit_id: String,
    submitted_at: String,
    pull_request_url: String,
}

// Compare the provider's URL as data. Never follow it.
pub(super) fn reviews(bytes: &[u8], pull_url: &str) -> Result<Vec<Review>> {
    struct List<'a>(&'a str);
    impl<'de> Visitor<'de> for List<'_> {
        type Value = Vec<Review>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("complete list of GitHub reviews")
        }
        fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Vec<Review>, S::Error> {
            #[derive(Deserialize)]
            #[serde(transparent)]
            struct Item(#[serde(deserialize_with = "object")] Record);

            let mut reviews = Vec::new();
            let mut seen = BTreeSet::new();
            let mut last = None;
            while let Some(Item(record)) = seq.next_element()? {
                let at = OffsetDateTime::parse(&record.submitted_at, &Rfc3339)
                    .map_err(|_| S::Error::custom(UNAVAILABLE))?;
                if reviews.len() == 100
                    || !record.pull_request_url.eq_ignore_ascii_case(self.0)
                    || !seen.insert(record.id)
                    || last.is_some_and(|previous| at < previous)
                    || !digest(&record.commit_id, 40)
                    || !matches!(
                        record.state.as_str(),
                        "APPROVED" | "DISMISSED" | "COMMENTED" | "CHANGES_REQUESTED"
                    )
                {
                    return Err(S::Error::custom(UNAVAILABLE));
                }
                last = Some(at);
                reviews.push(Review {
                    id: record.id,
                    actor: record.user.id,
                    state: record.state,
                    commit: record.commit_id,
                });
            }
            Ok(reviews)
        }
    }
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let reviews = de
        .deserialize_seq(List(pull_url))
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    de.end().map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    Ok(reviews)
}
