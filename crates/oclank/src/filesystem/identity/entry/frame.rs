//! A complete entry frame closes original parent and procfs selections around fixed metadata checks.

use std::io;
use std::os::fd::AsFd;

use super::{EntryError, SelectedEntry, VerificationControl, open_entry, same_metadata};
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::native::graph::{self, CheckedDirectories};
use crate::filesystem::identity::procfs::entry::CheckedDescriptorNames;

/// Keeps the final held-object check after complete original parent closing.
pub(super) fn recheck(
    entry: &SelectedEntry<'_>,
    control: VerificationControl<'_>,
) -> Result<(), EntryError> {
    graph::verify_roots_controlled([entry.native_parent()], control, |checked| {
        entry.kernel.recheck_entry_within(entry, &checked)
    })?;
    entry.check_descriptor_controlled(&entry.descriptor, control)
}

impl SelectedEntry<'_> {
    /// Borrows the original selection required by this entry's enclosing owner.
    pub(in crate::filesystem::identity) fn native_parent(&self) -> &NativeDirectory {
        &self.parent
    }

    /// Rechecks only fixed metadata queries inside both exact original borrowed scopes.
    pub(in crate::filesystem::identity) fn recheck_names(
        &self,
        checked: &CheckedDirectories<'_, '_>,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), EntryError> {
        checked.require(&self.parent)?;
        invocation.require(self.kernel)?;
        let control = checked.controls();
        self.check_named_descriptor(&self.descriptor, invocation, control)?;
        let named = control.query_owner(|| {
            open_entry(&self.parent, &self.name)
                .map_err(|error| super::lookup_error(error, super::LookupStage::Recheck))
        })?;
        self.check_named_descriptor(&named, invocation, control)?;
        Ok(control.checkpoint()?)
    }

    /// Checks the original held object after its enclosing native parent closing.
    pub(in crate::filesystem::identity) fn check_held_name_within(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), EntryError> {
        invocation.require(self.kernel)?;
        self.check_named_descriptor(&self.descriptor, invocation, invocation.controls())
    }

    fn check_named_descriptor(
        &self,
        descriptor: &impl AsFd,
        invocation: &CheckedDescriptorNames<'_, '_>,
        control: VerificationControl<'_>,
    ) -> Result<(), EntryError> {
        let metadata = control.query(|| rustix::fs::fstat(descriptor).map_err(io::Error::from))?;
        if !same_metadata(&self.metadata, &metadata)
            || invocation.read(self.kernel, descriptor)?.as_os_str() != self.path.as_os_str()
        {
            return Err(EntryError::Changed);
        }
        Ok(control.checkpoint()?)
    }
}

#[cfg(test)]
mod tests;
