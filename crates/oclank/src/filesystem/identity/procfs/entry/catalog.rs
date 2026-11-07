//! One complete catalog scope brackets every slot with the same original invocation checks.

use super::{CheckedDescriptorNames, PhantomData, Procfs, VerificationControl};
use crate::filesystem::identity::present_path::system::catalog::{
    CatalogError, InstallationCatalog,
};

impl Procfs {
    /// Checks all original installation slots before closing their shared invocation owner.
    pub(in crate::filesystem::identity) fn recheck_installation_catalog(
        &self,
        catalog: &InstallationCatalog<'_>,
        control: VerificationControl<'_>,
    ) -> Result<(), CatalogError> {
        catalog.require_context(self, control)?;
        catalog.require_initial_sources(control)?;
        self.recheck_controlled(control)
            .map_err(|error| catalog.invocation_error(error.into()))?;
        let invocation = CheckedDescriptorNames {
            owner: self,
            control,
            synchronous: PhantomData,
        };
        catalog.recheck_with_names(&invocation)?;
        self.recheck_controlled(control)
            .map_err(|error| catalog.invocation_error(error.into()))?;
        catalog.finish_controlled(control)
    }
}
