//! A token as the files hold it, never the token itself.

use std::fmt::Write as _;
use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;

/// A token, as the files hold it: its SHA-256, in lowercase hexadecimal.
///
/// The token itself goes to whoever presents it and nowhere else, so a copy of a file
/// that holds its hash yields nothing that can be presented.
#[derive(Debug, Clone, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TokenHash(String);

/// Compared without stopping where the two first differ, because one side is usually the
/// hash of a token somebody presented.
impl PartialEq for TokenHash {
    fn eq(&self, other: &Self) -> bool {
        bool::from(self.0.as_bytes().ct_eq(other.0.as_bytes()))
    }
}

/// Hashed as the hash is written down, so two that are equal hash alike.
impl Hash for TokenHash {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl TokenHash {
    /// The hash of `token`, as it is written down.
    #[must_use]
    pub fn of(token: &str) -> Self {
        let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, token.as_bytes());
        Self(hex(digest.as_ref()))
    }

    /// The hash as it is written down.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A hash as it was written down, read back: what another side of the wire hands over
    /// in place of the token.
    #[must_use]
    pub fn written(hash: &str) -> Self {
        Self(hash.to_owned())
    }
}

/// `bytes` in lowercase hexadecimal.
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            // Writing to a `String` cannot fail.
            let _ = write!(out, "{byte:02x}");
            out
        })
}

#[cfg(test)]
mod tests;
