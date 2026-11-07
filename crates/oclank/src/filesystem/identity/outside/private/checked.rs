//! Only the private owner can associate opened namespace facets with a native graph view.

use super::{PrivateDirectory, PrivateError};
#[cfg(target_os = "linux")]
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph::CheckedDirectories;
use crate::filesystem::identity::{IdentityError, VerificationError};

/// The original private owner whose complete profile opening passed in this native frame.
pub(in crate::filesystem::identity::outside) struct CheckedPrivateDirectory<'frame, 'observations> {
    owner: &'observations PrivateDirectory,
    native: &'frame CheckedDirectories<'frame, 'observations>,
}

impl<'frame, 'observations> CheckedPrivateDirectory<'frame, 'observations> {
    pub(super) const fn new(
        owner: &'observations PrivateDirectory,
        native: &'frame CheckedDirectories<'frame, 'observations>,
    ) -> Self {
        Self { owner, native }
    }

    pub(super) const fn native(&self) -> &CheckedDirectories<'frame, 'observations> {
        self.native
    }

    /// Requires the exact original private owner and its native allocation in this frame.
    pub(in crate::filesystem::identity::outside) fn require(
        &self,
        directory: &PrivateDirectory,
    ) -> Result<(), PrivateError> {
        if !std::ptr::eq(self.owner, directory) {
            return Err(IdentityError::from(VerificationError::MissingDependency).into());
        }
        self.native
            .require(&directory.outside.native)
            .map_err(PrivateError::from)
    }

    /// Copies original operation inputs without lending private profile or directory proof.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity::outside) const fn controls(
        &self,
    ) -> VerificationControl<'_> {
        self.native.controls()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
