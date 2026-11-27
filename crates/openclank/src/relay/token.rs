//! The relay's token: 256 random bits a session presents, shown once when
//! it is made. The relay keeps only its hash, so the file it reads gives no
//! one the token.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;

/// The file in the relay's folder that holds the token's hash.
pub(super) const FILE: &str = "token-hash";

/// The hash of the relay's token.
pub(super) struct Token(blake3::Hash);

impl Token {
    /// The token whose hash is at `path`; `None` when there is none yet.
    ///
    /// # Errors
    ///
    /// Returns why the file couldn't be read, or that it holds no hash.
    pub(super) fn read(path: &Path) -> io::Result<Option<Self>> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        blake3::Hash::from_hex(text.trim())
            .map(|hash| Some(Self(hash)))
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    /// Makes a token and writes its hash to `path`; returns it with the
    /// token itself, in hexadecimal.
    ///
    /// # Errors
    ///
    /// Returns why no random bits could be had or the file couldn't be
    /// written.
    pub(super) fn make(path: &Path) -> io::Result<(Self, String)> {
        let mut bits = [0; 32];
        getrandom::fill(&mut bits).map_err(io::Error::other)?;
        let secret = bits.iter().fold(String::new(), |mut secret, byte| {
            // Writing to a `String` cannot fail.
            let _ = write!(secret, "{byte:02x}");
            secret
        });
        Ok((Self::keep(path, &secret)?, secret))
    }

    /// The token whose secret is `secret`, its hash written to `path`.
    ///
    /// # Errors
    ///
    /// Returns why the file couldn't be written.
    pub(super) fn keep(path: &Path, secret: &str) -> io::Result<Self> {
        let token = Self(blake3::hash(secret.as_bytes()));
        fs::write(path, token.0.to_hex().as_str())?;
        Ok(token)
    }

    /// Whether `presented` is the token; `Hash`'s comparison takes the same
    /// time however much of it matches.
    pub(super) fn matches(&self, presented: &str) -> bool {
        blake3::hash(presented.as_bytes()) == self.0
    }
}
