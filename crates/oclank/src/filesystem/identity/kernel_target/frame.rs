//! Fresh endpoint facts share original invocation guards while final held metadata follows closing.

use std::os::fd::AsFd;

use super::{
    KernelTarget, KernelTargetError, LookupStage, VerificationControl, lookup, lookup_error,
};
use crate::filesystem::identity::procfs::entry::CheckedDescriptorNames;

impl KernelTarget<'_> {
    /// Rechecks another held endpoint with the original operation's native controls.
    pub(in crate::filesystem::identity) fn check_endpoint_controlled(
        &self,
        descriptor: &impl AsFd,
        control: VerificationControl<'_>,
    ) -> Result<(), KernelTargetError> {
        if self
            .kernel
            .descriptor_name_controlled(descriptor, control)?
            .as_os_str()
            != self.canonical.as_os_str()
        {
            return Err(KernelTargetError::Changed);
        }
        self.metadata.recheck_controlled(descriptor, control)?;
        Ok(control.checkpoint()?)
    }

    /// Checks original held, fresh whole lookup and final held names within one invocation scope.
    pub(in crate::filesystem::identity) fn recheck_names(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), KernelTargetError> {
        invocation.require(self.kernel)?;
        let control = invocation.controls();
        self.check_name_within(&self.descriptor, invocation)?;
        self.metadata
            .recheck_controlled(&self.descriptor, control)?;
        let selected = control.query_owner(|| {
            lookup(&self.source).map_err(|error| lookup_error(error, LookupStage::Recheck))
        })?;
        self.check_name_within(&selected, invocation)?;
        self.metadata.recheck_controlled(&selected, control)?;
        self.check_name_within(&self.descriptor, invocation)
    }

    /// Checks another original held endpoint inside the fixed invocation scope.
    pub(in crate::filesystem::identity) fn check_endpoint_within(
        &self,
        descriptor: &impl AsFd,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), KernelTargetError> {
        self.check_name_within(descriptor, invocation)?;
        self.metadata
            .recheck_controlled(descriptor, invocation.controls())?;
        Ok(())
    }

    fn check_name_within(
        &self,
        descriptor: &impl AsFd,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), KernelTargetError> {
        if invocation.read(self.kernel, descriptor)?.as_os_str() != self.canonical.as_os_str() {
            return Err(KernelTargetError::Changed);
        }
        Ok(())
    }

    /// Retains the final original held metadata/access check after invocation closing.
    pub(in crate::filesystem::identity) fn check_held_metadata(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), KernelTargetError> {
        Ok(self
            .metadata
            .recheck_controlled(&self.descriptor, control)?)
    }
}

#[cfg(test)]
mod tests;
