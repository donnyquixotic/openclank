//! A fixed slot acquisition closes every original owner before returning a physical projection.

use super::{CheckedDescriptorNames, PhantomData, Procfs, VerificationControl};
use crate::filesystem::identity::present_path::system::catalog::slot::SlotMetadata;
use crate::filesystem::identity::present_path::system::catalog::{CatalogError, ObjectId};

impl Procfs {
    /// Acquires one code-owned slot's physical projection without releasing a partial proof.
    pub(in crate::filesystem::identity) fn observe_installation_slot(
        &self,
        slot: &SlotMetadata<'_, '_, '_>,
        control: VerificationControl<'_>,
    ) -> Result<Option<ObjectId>, CatalogError> {
        slot.require_context(self, control)?;
        slot.require_initial_source(control)?;
        self.recheck_controlled(control)
            .map_err(|error| slot.invocation_error(error.into()))?;
        let invocation = CheckedDescriptorNames {
            owner: self,
            control,
            synchronous: PhantomData,
        };
        let object = slot.observe_with_names(&invocation)?;
        self.recheck_controlled(control)
            .map_err(|error| slot.invocation_error(error.into()))?;
        slot.finish_controlled(control)?;
        Ok(object)
    }
}
