//! One original route graph closes before every final held-link check and invocation closing.

use super::{Collector, EntryError, PresentPathError};
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::native::graph;
use crate::filesystem::identity::procfs::entry::CheckedDescriptorNames;

impl Collector<'_> {
    fn native_roots(&self) -> impl Iterator<Item = &NativeDirectory> {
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
            for link in &self.links {
                link.entry.recheck_names(&checked, invocation)?;
                link.metadata
                    .recheck_controlled(link.entry.descriptor(), invocation.controls())?;
                link.entry.recheck_names(&checked, invocation)?;
            }
            Ok::<(), PresentPathError>(())
        })?;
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

#[cfg(test)]
mod tests;
