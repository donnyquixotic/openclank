//! Fixed entry and route verifiers borrow original invocation objects until their complete closing checks.

use std::marker::PhantomData;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::rc::Rc;

use super::descriptor_name::DescriptorNameError;
use super::{Procfs, VerificationControl};
use crate::filesystem::identity::entry::{EntryError, SelectedEntry};
use crate::filesystem::identity::native::graph::CheckedDirectories;

/// Original procfs objects borrowed only by fixed entry and route metadata verifiers.
pub(in crate::filesystem::identity) struct CheckedDescriptorNames<'owner, 'operation> {
    owner: &'owner Procfs,
    control: VerificationControl<'operation>,
    synchronous: PhantomData<Rc<()>>,
}

impl CheckedDescriptorNames<'_, '_> {
    /// Copies original control inputs without exposing a successful verification predicate.
    pub(in crate::filesystem::identity) const fn controls(&self) -> VerificationControl<'_> {
        self.control
    }

    /// Rejects a separately captured invocation route before querying a descriptor.
    pub(in crate::filesystem::identity) fn require(
        &self,
        original: &Procfs,
    ) -> Result<(), DescriptorNameError> {
        self.control.checkpoint()?;
        if !std::ptr::eq(self.owner, original) {
            return Err(DescriptorNameError::Changed);
        }
        Ok(())
    }

    /// Reads current lossless kernel name bytes through these exact original objects.
    pub(in crate::filesystem::identity) fn read(
        &self,
        original: &Procfs,
        fd: &impl AsFd,
    ) -> Result<PathBuf, DescriptorNameError> {
        self.require(original)?;
        self.owner.read_descriptor_name(fd, self.control)
    }
}

impl Procfs {
    /// Brackets one fixed entry metadata verifier with complete original invocation checks.
    pub(in crate::filesystem::identity) fn recheck_entry_within(
        &self,
        entry: &SelectedEntry<'_>,
        checked: &CheckedDirectories<'_, '_>,
    ) -> Result<(), EntryError> {
        checked.require(entry.native_parent())?;
        let control = checked.controls();
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)?;
        let names = CheckedDescriptorNames {
            owner: self,
            control,
            synchronous: PhantomData,
        };
        entry.recheck_names(checked, &names)?;
        self.recheck_controlled(control)
            .map_err(DescriptorNameError::from)?;
        Ok(control.checkpoint()?)
    }
}

mod catalog;
mod catalog_slot;
mod collector;
mod file_profile;
mod missing_path;
mod present_path;
mod reused_directory;
mod system_path;
mod target;
