//! One fixed present-path scope closes original invocation objects before final endpoint metadata.

use super::{
    CheckedDescriptorNames, DescriptorNameError, PhantomData, Procfs, VerificationControl,
};
use crate::filesystem::identity::kernel_target::KernelTargetError;
use crate::filesystem::identity::present_path::{PresentPath, PresentPathError};

impl Procfs {
    /// Brackets every original endpoint, entry and alias without releasing a partial path proof.
    pub(in crate::filesystem::identity) fn recheck_present_path(
        &self,
        path: &PresentPath<'_, '_>,
        control: VerificationControl<'_>,
    ) -> Result<(), PresentPathError> {
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)
            .map_err(KernelTargetError::from)?;
        let invocation = CheckedDescriptorNames {
            owner: self,
            control,
            synchronous: PhantomData,
        };
        path.recheck_with_names(&invocation)?;
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)
            .map_err(KernelTargetError::from)?;
        path.check_held_endpoint_metadata(control)?;
        control.checkpoint().map_err(KernelTargetError::from)?;
        Ok(())
    }
}
