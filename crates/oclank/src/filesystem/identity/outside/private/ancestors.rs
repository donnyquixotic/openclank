//! Private protection ancestors join every complete physical-plan cut without lending proof across sync.

use super::{PrivateDirectory, PrivateError, VerificationControl};
use crate::filesystem::identity::native::selection_walk::ancestors::{
    OutsideAncestorPlan, private::PrivateAncestorPlan,
};

impl PrivateDirectory {
    /// Checks the original private chain and physical plan in one complete native frame.
    pub(in crate::filesystem::identity) fn verify_ancestors(
        &self,
        plan: &OutsideAncestorPlan<'_>,
        control: VerificationControl<'_>,
    ) -> Result<(), PrivateError> {
        control.checkpoint()?;
        plan.require_owner(self)?;
        self.verify_native(&[], plan.dependencies(), control, |checked| {
            plan.recheck_within(checked.native())
                .map_err(PrivateError::from)
        })
    }

    pub(super) fn sync_ancestors_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), PrivateError> {
        PrivateAncestorPlan::collect(self, control)?.sync_all(control)
    }
}
