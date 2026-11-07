//! Original source absence remains a fixed native lookup inside its complete private owner frame.

use std::ffi::OsStr;

use super::{PrivateDirectory, PrivateError, VerificationControl};
use crate::filesystem::identity::native::require_child_name;
use crate::filesystem::identity::outside::source_snapshot::{SourceSnapshotError, frame};

impl PrivateDirectory {
    /// Rechecks the original normal source name without selecting or adopting a new observation.
    pub(in crate::filesystem::identity::outside) fn verify_source_absence(
        &self,
        name: &OsStr,
        control: VerificationControl<'_>,
    ) -> Result<(), SourceSnapshotError> {
        control.checkpoint().map_err(PrivateError::from)?;
        require_child_name(name).map_err(PrivateError::from)?;
        self.verify(control, |checked| frame::check_absent(self, name, checked))
    }
}
