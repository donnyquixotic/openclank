//! Private ancestor requests retain complete protection ownership around every native sync.

use super::{OutsideAncestorPlan, VerificationControl, sync_directory_controlled};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::outside::private::{PrivateDirectory, PrivateError};

/// One sync request's exact original private owner and retained physical plan.
pub(in crate::filesystem::identity) struct PrivateAncestorPlan<'owner> {
    owner: &'owner PrivateDirectory,
    plan: OutsideAncestorPlan<'owner>,
}

impl<'owner> PrivateAncestorPlan<'owner> {
    /// Collects metadata between complete checks of the original private owner and final chain.
    pub(in crate::filesystem::identity) fn collect(
        owner: &'owner PrivateDirectory,
        control: VerificationControl<'_>,
    ) -> Result<Self, PrivateError> {
        owner.recheck_controlled(control)?;
        let plan = OutsideAncestorPlan::collect_pending(owner.outside(), control)?;
        owner.verify_ancestors(&plan, control)?;
        Ok(Self { owner, plan })
    }

    /// Synchronizes the chain with this request's complete original private owner on both sides.
    pub(in crate::filesystem::identity) fn sync_all(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), PrivateError> {
        self.sync_with(control, |directory| {
            sync_directory_controlled(directory.directory(), control)
        })
    }

    fn sync_with(
        &self,
        control: VerificationControl<'_>,
        mut synchronize: impl FnMut(&NativeDirectory) -> Result<(), IdentityError>,
    ) -> Result<(), PrivateError> {
        for directory in &self.plan.directories {
            self.owner.verify_ancestors(&self.plan, control)?;
            control.checkpoint()?;
            synchronize(directory)?;
            control.checkpoint()?;
            self.owner.verify_ancestors(&self.plan, control)?;
        }
        self.owner.verify_ancestors(&self.plan, control)
    }
}

impl OutsideAncestorPlan<'_> {
    /// Requires the exact outside owner whose original selections define this request.
    pub(in crate::filesystem::identity) fn require_owner(
        &self,
        owner: &PrivateDirectory,
    ) -> Result<(), PrivateError> {
        if !std::ptr::eq(self.owner, owner.outside().as_ref()) {
            return Err(IdentityError::from(
                crate::filesystem::identity::VerificationError::MissingDependency,
            )
            .into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
