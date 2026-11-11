//! Fixtures the binary's unit tests share: a key no output may show, and a
//! temporary directory that removes itself.

use std::env;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};

use oclank_core::record::SessionId;

/// A key the redactor knows as a value; it matches no credential pattern.
pub(crate) const KEY: &str = "fixture-key-0123456789";

/// A directory under the system's temporary directory, unique to one test and
/// removed with everything in it when dropped.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    /// Names a fresh directory for `label`'s tests, without creating it.
    pub(crate) fn named(label: &str) -> Self {
        Self(env::temp_dir().join(format!("oclank-{label}-{}", SessionId::generate())))
    }

    /// Creates a fresh directory for `label`'s tests.
    pub(crate) fn created(label: &str) -> Self {
        Self::created_in(&env::temp_dir(), label)
    }

    /// Creates an owned temporary directory on the fixture filesystem `parent` selects.
    pub(crate) fn created_in(parent: &Path, label: &str) -> Self {
        let scratch = Self(parent.join(format!("oclank-{label}-{}", SessionId::generate())));
        fs::create_dir_all(&scratch).unwrap();
        scratch
    }
}

impl Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Some tests never create the directory, and a failed removal only
        // leaves litter in the temporary directory, so neither fails the test.
        let _ = fs::remove_dir_all(&self.0);
    }
}
