//! The exact missing component and both whole-input lookups retain their original route.

use super::{KernelTarget, KernelTargetError, MissingPath, MissingPathError, PresentPathError};
use crate::filesystem::identity::entry::EntryError;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph;
use crate::filesystem::identity::procfs::entry::CheckedDescriptorNames;
use std::path::Path;

impl MissingPath<'_, '_> {
    /// Retains the whole-input lookup's native failures without treating them as ordinary absence.
    pub(in crate::filesystem::identity) fn require_missing_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), MissingPathError> {
        match KernelTarget::open_under_control(
            Path::new(self.source.as_str()),
            self.kernel,
            control,
        ) {
            Err(KernelTargetError::SourceMissing) => {
                control
                    .checkpoint()
                    .map_err(EntryError::from)
                    .map_err(PresentPathError::from)?;
                Ok(())
            }
            Err(error) => Err(PresentPathError::from(error).into()),
            Ok(_) => Err(MissingPathError::Changed),
        }
    }

    /// Verifies all original route facts around both real ordinary-child absence queries.
    pub(in crate::filesystem::identity) fn recheck_with_names(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), PresentPathError> {
        invocation.require(self.kernel).map_err(EntryError::from)?;
        invocation
            .require(self.graph.kernel)
            .map_err(EntryError::from)?;
        graph::verify_roots_controlled(
            self.graph.native_roots(),
            invocation.controls(),
            |checked| self.recheck_facts_within(&checked, invocation),
        )?;
        self.graph.check_held_names(invocation)
    }

    /// Retains both absence queries and original aliases in an enclosing metadata graph.
    pub(in crate::filesystem::identity::present_path) fn recheck_facts_within(
        &self,
        checked: &graph::CheckedDirectories<'_, '_>,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), PresentPathError> {
        invocation.require(self.kernel).map_err(EntryError::from)?;
        self.graph.check_links_within(checked, invocation)?;
        self.missing.recheck_within(checked, &self.graph.current)?;
        self.graph.check_links_within(checked, invocation)
    }
}

#[cfg(test)]
mod tests;
