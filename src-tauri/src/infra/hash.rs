//! SHA-256 whose digest prints as hex. `digest` 0.11 no longer implements
//! `LowerHex`, and stored cache keys and receipts are lowercase hex.

use sha2::Digest as _;
use std::{fmt, ops::Deref};

#[derive(Clone, Default)]
pub struct Sha256(sha2::Sha256);

pub struct Sha256Digest([u8; 32]);

impl Sha256 {
    pub fn new() -> Self {
        Self(sha2::Sha256::new())
    }

    pub fn digest(data: impl AsRef<[u8]>) -> Sha256Digest {
        Sha256Digest(sha2::Sha256::digest(data).into())
    }

    pub fn update(&mut self, data: impl AsRef<[u8]>) {
        self.0.update(data);
    }

    pub fn finalize(self) -> Sha256Digest {
        Sha256Digest(self.0.finalize().into())
    }
}

impl fmt::LowerHex for Sha256Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl Deref for Sha256Digest {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl From<Sha256Digest> for [u8; 32] {
    fn from(digest: Sha256Digest) -> Self {
        digest.0
    }
}

#[cfg(test)]
mod tests {
    use super::Sha256;

    /// Stored digests are compared as text, so every byte keeps two digits.
    #[test]
    fn digest_is_64_lowercase_hex_digits() {
        assert_eq!(
            format!("{:x}", Sha256::digest("39")),
            "0b918943df0962bc7a1824c0555a389347b4febdc7cf9d1254406d80ce44e3f9"
        );
        let mut hash = Sha256::new();
        hash.update("3");
        hash.update("9");
        assert_eq!(hash.finalize()[..], Sha256::digest("39")[..]);
    }
}
