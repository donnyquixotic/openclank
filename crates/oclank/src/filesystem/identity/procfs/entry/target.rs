//! One fixed endpoint verifier closes original invocation objects before final held metadata.

use super::{
    CheckedDescriptorNames, DescriptorNameError, PhantomData, Procfs, VerificationControl,
};
use crate::filesystem::identity::kernel_target::{KernelTarget, KernelTargetError};

impl Procfs {
    /// Brackets endpoint names and whole lookup, then retains its final held-object check.
    pub(in crate::filesystem::identity) fn recheck_target(
        &self,
        target: &KernelTarget<'_>,
        control: VerificationControl<'_>,
    ) -> Result<(), KernelTargetError> {
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)?;
        let invocation = CheckedDescriptorNames {
            owner: self,
            control,
            synchronous: PhantomData,
        };
        target.recheck_names(&invocation)?;
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)?;
        target.check_held_metadata(control)?;
        Ok(control.checkpoint()?)
    }
}
