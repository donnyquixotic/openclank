//! A fixed route scope keeps invocation guards through native closing and final held-entry checks.

use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::{
    CheckedDescriptorNames, DescriptorNameError, PhantomData, Procfs, VerificationControl,
};
use crate::filesystem::identity::entry::EntryError;
use crate::filesystem::identity::present_path::{Collector, PresentPathError};

impl Procfs {
    /// Brackets the complete fixed route verifier with original invocation checks.
    pub(in crate::filesystem::identity) fn recheck_collector(
        &self,
        route: &Collector<'_>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), PresentPathError> {
        self.recheck_collector_controlled(route, VerificationControl::bounded(deadline, cancel))
    }

    /// Uses the route's original controls for every fixed native metadata query.
    pub(in crate::filesystem::identity) fn recheck_collector_controlled(
        &self,
        route: &Collector<'_>,
        control: VerificationControl<'_>,
    ) -> Result<(), PresentPathError> {
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)
            .map_err(EntryError::from)?;
        let invocation = CheckedDescriptorNames {
            owner: self,
            control,
            synchronous: PhantomData,
        };
        route.recheck_with_names(&invocation)?;
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)
            .map_err(EntryError::from)?;
        control.checkpoint().map_err(EntryError::from)?;
        Ok(())
    }
}
