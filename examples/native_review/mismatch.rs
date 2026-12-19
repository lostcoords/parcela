//! Test-only fault. Flip one bit of the first hexadecimal digit. Applying
//! this operation twice restores the original broker-supplied digest.
use anyhow::{Result, ensure};

pub fn flip_bit(digest: &str) -> Result<String> {
    ensure!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "invalid fixture digest"
    );
    let first = u8::from_str_radix(&digest[..1], 16)?;
    Ok(format!("{:x}{}", first ^ 1, &digest[1..]))
}
