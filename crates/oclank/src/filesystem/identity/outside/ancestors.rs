//! Directory durability walks retained native parents through the filesystem root.

#[cfg(any(not(target_os = "linux"), test))]
use super::{IdentityError, NativeDirectory};
use super::{OutsideDirectory, OutsideError};
#[cfg(target_os = "linux")]
use crate::filesystem::identity::native::control::VerificationControl;
#[cfg(target_os = "linux")]
use crate::filesystem::identity::native::selection_walk::ancestors::OutsideAncestorPlan;
#[cfg(not(target_os = "linux"))]
use std::sync::Arc;

impl OutsideDirectory {
    /// Synchronizes this directory and every retained physical ancestor through root.
    ///
    /// The caller must also synchronize the checked authority file before publication.
    pub(crate) fn sync_ancestors(&self) -> Result<(), OutsideError> {
        #[cfg(target_os = "linux")]
        {
            OutsideAncestorPlan::collect(self, VerificationControl::unbounded())?
                .sync_all(VerificationControl::unbounded())
        }
        #[cfg(not(target_os = "linux"))]
        self.sync_ancestors_with(NativeDirectory::sync_all)
    }

    #[cfg(any(not(target_os = "linux"), test))]
    fn sync_ancestors_with(
        &self,
        synchronize: impl FnMut(&NativeDirectory) -> Result<(), IdentityError>,
    ) -> Result<(), OutsideError> {
        #[cfg(target_os = "linux")]
        {
            OutsideAncestorPlan::collect(self, VerificationControl::unbounded())?
                .sync_with(VerificationControl::unbounded(), synchronize)
        }
        #[cfg(not(target_os = "linux"))]
        self.sync_ancestors_cold(synchronize)
    }

    #[cfg(not(target_os = "linux"))]
    fn sync_ancestors_cold(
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
