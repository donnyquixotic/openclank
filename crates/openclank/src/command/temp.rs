//! A temp directory private to you, removed with everything in it when it
//! is dropped: the session's, where sandboxed commands write and `$TMPDIR`
//! points for them.

use std::fs::{self, DirBuilder};
use std::io;
use std::path::{Path, PathBuf};

use openclank_core::record::SessionId;

/// A fresh directory under the system's temp directory, readable only by you.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    /// Makes the directory: on Windows under your own temp folder, which
    /// only you can read.
    ///
    /// # Errors
    ///
    /// Returns the failure to make it.
    pub(crate) fn create() -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("openclank-{}", SessionId::generate()));
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut DirBuilder::new(), 0o700).create(&path)?;
        #[cfg(windows)]
        DirBuilder::new().create(&path)?;
        // Bubblewrap binds the real path, and links followed is how the
        // file tools compare paths.
        fs::canonicalize(&path).map(Self)
    }

    /// Where it is, links followed.
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // A directory left behind is litter in the system's temp directory,
        // which it cleans itself.
        fs::remove_dir_all(&self.0).ok();
    }
}
