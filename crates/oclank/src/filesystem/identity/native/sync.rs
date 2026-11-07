//! Standalone directory synchronization brackets its fixed local IO with fresh original identity cuts.

use super::{IdentityError, NativeDirectory, VerificationControl, sync_directory_controlled};

impl NativeDirectory {
    /// Applies the same original controls to complete pre/post checks and the local sync primitive.
    pub(super) fn sync_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), IdentityError> {
        self.recheck_controlled(control)?;
        sync_directory_controlled(&self.directory, control)?;
        self.recheck_controlled(control)
    }
}

#[cfg(test)]
mod tests;
