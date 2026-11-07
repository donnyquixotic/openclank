//! A fixed system metadata scope closes original invocation objects before its final path tail.

use super::{CheckedDescriptorNames, PhantomData, Procfs, VerificationControl};
use crate::filesystem::identity::present_path::system::{SystemPathError, SystemPathMetadata};

impl Procfs {
    /// Shares invocation guards across exact original path and system-directory facets.
    pub(in crate::filesystem::identity) fn recheck_system_path(
        &self,
        path: &SystemPathMetadata<'_, '_>,
        control: VerificationControl<'_>,
    ) -> Result<(), SystemPathError> {
        path.require_initial_source(control)?;
        self.recheck_controlled(control)
            .map_err(|error| path.invocation_error(error.into()))?;
        let invocation = CheckedDescriptorNames {
            owner: self,
            control,
            synchronous: PhantomData,
        };
        path.recheck_with_names(&invocation)?;
        self.recheck_controlled(control)
            .map_err(|error| path.invocation_error(error.into()))?;
        path.finish_controlled(control)
    }
}
