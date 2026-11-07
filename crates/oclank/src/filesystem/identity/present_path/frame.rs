//! One original route graph closes before every final held-link check and invocation closing.

use super::{Collector, EntryError, PresentPath, PresentPathError};
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph;
use crate::filesystem::identity::procfs::entry::CheckedDescriptorNames;

impl Collector<'_> {
    /// Borrows explicit original route roles for an enclosing verification graph.
    pub(super) fn native_roots(&self) -> impl Iterator<Item = &NativeDirectory> {
        [self.root.as_ref(), self.current.as_ref()]
            .into_iter()
            .chain(self.directories.iter().map(AsRef::as_ref))
            .chain(self.links.iter().map(|link| link.entry.native_parent()))
    }

    /// Checks every original link in one route frame, retaining final held checks after closing.
    pub(in crate::filesystem::identity) fn recheck_with_names(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), PresentPathError> {
        invocation.require(self.kernel).map_err(EntryError::from)?;
        graph::verify_roots_controlled(self.native_roots(), invocation.controls(), |checked| {
            self.check_links_within(&checked, invocation)
        })?;
        self.check_held_names(invocation)
    }

    pub(super) fn check_links_within(
        &self,
        checked: &graph::CheckedDirectories<'_, '_>,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), PresentPathError> {
        invocation.require(self.kernel).map_err(EntryError::from)?;
        for directory in self.native_roots() {
            checked.require(directory)?;
        }
        for link in &self.links {
            link.entry.recheck_names(checked, invocation)?;
            link.metadata
                .recheck_controlled(link.entry.descriptor(), invocation.controls())?;
            link.entry.recheck_names(checked, invocation)?;
        }
        Ok(())
    }

    pub(super) fn check_held_names(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), PresentPathError> {
        for link in &self.links {
            link.entry.check_held_name_within(invocation)?;
        }
        invocation
            .controls()
            .checkpoint()
            .map_err(EntryError::from)?;
        Ok(())
    }
}

impl PresentPath<'_, '_> {
    /// Checks all original path facts in one native graph before final held-name checks.
    pub(in crate::filesystem::identity) fn recheck_with_names(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), PresentPathError> {
        invocation
            .require(self.graph.kernel)
            .map_err(EntryError::from)?;
        let roots = self
            .graph
            .native_roots()
            .chain([self.final_entry.native_parent()]);
        graph::verify_roots_controlled(roots, invocation.controls(), |checked| {
            self.recheck_facts_within(&checked, invocation)
        })?;
        self.check_held_names_within(invocation)
    }

    /// Checks fixed original path facts under both enclosing metadata scopes.
    pub(super) fn recheck_facts_within(
        &self,
        checked: &graph::CheckedDirectories<'_, '_>,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), PresentPathError> {
        self.endpoint.recheck_names(invocation)?;
        self.graph.check_links_within(checked, invocation)?;
        self.final_entry.recheck_names(checked, invocation)?;
        self.endpoint
            .check_endpoint_within(self.final_entry.descriptor(), invocation)?;
        self.endpoint
            .recheck_names(invocation)
            .map_err(PresentPathError::from)
    }

    /// Keeps final original held names after their enclosing directory closing.
    pub(super) fn check_held_names_within(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), PresentPathError> {
        self.graph.check_held_names(invocation)?;
        self.final_entry.check_held_name_within(invocation)?;
        invocation
            .controls()
            .checkpoint()
            .map_err(EntryError::from)?;
        Ok(())
    }

    /// Retains the final original endpoint metadata/access check after invocation closing.
    pub(in crate::filesystem::identity) fn check_held_endpoint_metadata(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), PresentPathError> {
        Ok(self.endpoint.check_held_metadata(control)?)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod present_tests;
