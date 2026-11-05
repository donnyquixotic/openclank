//! Directory durability walks retained native parents through the filesystem root.

use super::{IdentityError, NativeDirectory, OutsideDirectory, OutsideError};
use std::sync::Arc;

impl OutsideDirectory {
    /// Synchronizes this directory and every retained physical ancestor through root.
    ///
    /// The caller must also synchronize the checked authority file before publication.
    pub(crate) fn sync_ancestors(&self) -> Result<(), OutsideError> {
        self.sync_ancestors_with(NativeDirectory::sync_all)
    }

    fn sync_ancestors_with(
        &self,
        mut synchronize: impl FnMut(&NativeDirectory) -> Result<(), IdentityError>,
    ) -> Result<(), OutsideError> {
        self.recheck()?;
        let mut directories = Vec::new();
        let mut next = Some(Arc::clone(&self.native));
        while let Some(native) = next {
            next = native.parent()?;
            directories.push(Self::bind(native, &self.repository, &self.worktree)?);
        }
        for directory in &directories {
            directory.sync_with(&mut synchronize)?;
        }
        for directory in &directories {
            directory.recheck()?;
        }
        Ok(())
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;
