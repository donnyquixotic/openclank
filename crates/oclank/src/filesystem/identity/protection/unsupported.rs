//! Authority stays unavailable until the full native enforcement and access proof exists.

use std::fs::File;

use super::ProtectionError;
use crate::filesystem::identity::native::NativeDirectory;

/// A native principal whose protection backend cannot establish binding authority.
#[derive(Clone, Copy)]
pub(crate) struct InvocationUser;

#[expect(
    clippy::unused_self,
    reason = "Supported native checks use the captured user through this method interface"
)]
impl InvocationUser {
    /// Retains the unsupported state without fabricating native ownership facts.
    pub(crate) const fn capture() -> Self {
        Self
    }

    /// Refuses directory protection without a complete reviewed native backend.
    pub(crate) const fn check_directory(
        self,
        _directory: &NativeDirectory,
    ) -> Result<(), ProtectionError> {
        Err(ProtectionError::UnsupportedProtection)
    }

    /// Refuses file protection without a complete reviewed native backend.
    pub(crate) const fn check_file(self, _file: &File) -> Result<(), ProtectionError> {
        Err(ProtectionError::UnsupportedProtection)
    }

    /// Refuses retired-file protection without a complete reviewed native backend.
    pub(crate) const fn check_retired_file(self, _file: &File) -> Result<(), ProtectionError> {
        Err(ProtectionError::UnsupportedProtection)
    }
}

#[cfg(test)]
mod tests;
