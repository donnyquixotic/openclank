//! A directory under the system's temporary directory for one test, removed
//! with everything in it when dropped.

use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};

use crate::record::SessionId;

pub(crate) struct Scratch(PathBuf);

impl Scratch {
    /// Creates a fresh directory, with links in its path resolved so the
    /// workspace and the test name it alike.
    pub(crate) fn new() -> Self {
        let path = std::env::temp_dir().join(format!("openclank-core-{}", SessionId::generate()));
        fs::create_dir_all(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }

    /// Writes `content` to `relative`, creating its directories.
    pub(crate) fn file(&self, relative: &str, content: &str) -> PathBuf {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }
}

impl Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A failed removal only leaves litter in the temporary directory.
        let _ = fs::remove_dir_all(&self.0);
    }
}
