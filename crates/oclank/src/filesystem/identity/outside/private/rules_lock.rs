//! The rules namespace and its original named lock file share one complete private frame.

use super::{PrivateDirectory, PrivateError, VerificationControl};
use crate::filesystem::identity::outside::private_file::{PrivateFile, PrivateFileError};
use crate::filesystem::identity::outside::scope::rules_lock::RulesLockError;

impl PrivateDirectory {
    /// Checks the exact rules namespace and named file without borrowing scope freshness.
    pub(in crate::filesystem::identity::outside) fn verify_rules_lock(
        &self,
        file: &PrivateFile,
        control: VerificationControl<'_>,
    ) -> Result<(), RulesLockError> {
        control.checkpoint().map_err(PrivateError::from)?;
        if !std::ptr::eq(self, file.parent().as_ref()) {
            return Err(PrivateFileError::Changed.into());
        }
        self.verify(control, |checked| {
            file.recheck_within(checked).map_err(RulesLockError::from)
        })
    }
}
