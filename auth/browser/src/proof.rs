//! Proof of possession for one browser profile. The private key stays in
//! origin-scoped browser storage. Both the HTTP boundary and the verifier
//! require the configured origin. No user identifier is sent in a challenge.
use super::*;
use aws_lc_rs::{
    rand::{SecureRandom, SystemRandom},
    signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

#[derive(Clone, Serialize)]
pub struct Options {
    challenge: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Registration {
    public_key: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Assertion {
    signature: String,
}

pub(super) fn valid_key(key: &[u8]) -> bool {
    key.len() == 65
        && key[0] == 4
        && UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, key)
            .parse()
            .is_ok()
}

impl Options {
    pub(super) fn fresh() -> Result<Self> {
        let mut bytes = [0u8; 32];
        SystemRandom::new().fill(&mut bytes).map_err(|_| Denied)?;
        Ok(Self {
            challenge: URL_SAFE_NO_PAD.encode(bytes),
        })
    }

    fn verify(&self, step: &str, origin: &str, key: &[u8], signature: &str) -> Result<()> {
        let message = format!("Parcela dashboard v1\n{step}\n{origin}\n{}", self.challenge);
        let signature = URL_SAFE_NO_PAD.decode(signature).map_err(|_| Denied)?;
        require(signature.len() == 64)?;
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, key)
            .verify(message.as_bytes(), &signature)
            .map_err(|_| Denied)
    }
}

impl Registration {
    pub(super) fn verify(self, challenge: &Options, origin: &str) -> Result<Vec<u8>> {
        let key = URL_SAFE_NO_PAD
            .decode(self.public_key)
            .map_err(|_| Denied)?;
        require(valid_key(&key))?;
        challenge.verify("register", origin, &key, &self.signature)?;
        Ok(key)
    }
}

impl Assertion {
    pub(super) fn verify(self, challenge: &Options, origin: &str, key: &[u8]) -> Result<()> {
        challenge.verify("login", origin, key, &self.signature)
    }
}
