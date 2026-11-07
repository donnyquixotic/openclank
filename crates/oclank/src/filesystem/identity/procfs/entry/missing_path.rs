//! One fixed missing-path scope retains precise absence and final whole-input lookup controls.

use super::{
    CheckedDescriptorNames, DescriptorNameError, PhantomData, Procfs, VerificationControl,
};
use crate::filesystem::identity::entry::EntryError;
use crate::filesystem::identity::present_path::PresentPathError;
use crate::filesystem::identity::present_path::missing::{MissingPath, MissingPathError};

impl Procfs {
    /// Shares original invocation guards without releasing a partial missing-path observation.
    pub(in crate::filesystem::identity) fn recheck_missing_path(
        &self,
        path: &MissingPath<'_, '_>,
        control: VerificationControl<'_>,
    ) -> Result<(), MissingPathError> {
        path.require_missing_controlled(control)?;
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)
            .map_err(EntryError::from)
            .map_err(PresentPathError::from)?;
        let invocation = CheckedDescriptorNames {
            owner: self,
            control,
            synchronous: PhantomData,
        };
        path.recheck_with_names(&invocation)?;
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)
            .map_err(EntryError::from)
            .map_err(PresentPathError::from)?;
        path.require_missing_controlled(control)
    }
}
