//! Content hashes, which tell whether a file changed since it was read.

/// A BLAKE3 hash in lowercase hexadecimal.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ContentHash(String);

impl ContentHash {
    /// The hash of `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self(blake3::hash(bytes).to_hex().to_string())
    }

    /// The hexadecimal text of the hash.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
