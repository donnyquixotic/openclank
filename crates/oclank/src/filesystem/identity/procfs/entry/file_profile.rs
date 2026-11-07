//! Fixed file metadata acquisition releases its original invocation guards before the final endpoint cut.

use super::{
    CheckedDescriptorNames, DescriptorNameError, PhantomData, Procfs, VerificationControl,
};
use crate::filesystem::identity::kernel_target::KernelTargetError;
use crate::filesystem::identity::present_path::system::SystemPathError;
use crate::filesystem::identity::present_path::{PresentPath, PresentPathError};

impl Procfs {
    /// Acquires the installation file mode without releasing an invocation or directory proof.
    pub(in crate::filesystem::identity) fn observe_installation_file(
        &self,
        path: &PresentPath<'_, '_>,
        control: VerificationControl<'_>,
    ) -> Result<u32, SystemPathError> {
        control.checkpoint().map_err(PresentPathError::from)?;
        path.require_file_invocation(self)?;
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)
            .map_err(KernelTargetError::from)
            .map_err(PresentPathError::from)?;
        let invocation = CheckedDescriptorNames {
            owner: self,
            control,
            synchronous: PhantomData,
        };
        let mode = path.observe_file_with_names(&invocation)?;
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)
            .map_err(KernelTargetError::from)
            .map_err(PresentPathError::from)?;
        path.check_held_endpoint_metadata(control)?;
        control.checkpoint().map_err(PresentPathError::from)?;
        Ok(mode)
    }
}
