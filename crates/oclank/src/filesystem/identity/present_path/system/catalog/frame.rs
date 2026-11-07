//! One invocation owner retains both complete directory and system checks around every slot identity query.

use super::{
    CatalogError, InstallationCatalog, MetadataClass, ObjectId, OriginalPath, Procfs,
    SystemPathError, require_distinct_programs, require_filename,
};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::procfs::descriptor_name::DescriptorNameError;
use crate::filesystem::identity::procfs::entry::CheckedDescriptorNames;
use std::io;

impl InstallationCatalog<'_> {
    /// Rejects foreign invocations, altered literals and mismatched original profile roles before I/O.
    pub(in crate::filesystem::identity) fn require_context(
        &self,
        kernel: &Procfs,
        control: VerificationControl<'_>,
    ) -> Result<(), CatalogError> {
        for slot in &self.slots {
            control.checkpoint()?;
            if !std::ptr::eq(slot.observation.original.graph().kernel, kernel)
                || slot.observation.source().as_str() != slot.slot.literal()?.as_str()
            {
                return Err(CatalogError::Changed);
            }
            slot.observation
                .require_directory_roles()
                .map_err(SystemPathError::from)?;
        }
        Ok(())
    }

    /// Preserves every original whole-input missing lookup before invocation opening.
    pub(in crate::filesystem::identity) fn require_initial_sources(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), CatalogError> {
        for slot in &self.slots {
            slot.observation.require_initial_source(control)?;
        }
        Ok(())
    }

    /// Attributes shared invocation failure through the first original slot's existing path seam.
    pub(in crate::filesystem::identity) fn invocation_error(
        &self,
        error: DescriptorNameError,
    ) -> CatalogError {
        self.slots[0].observation.invocation_error(error).into()
    }

    /// Rechecks every slot while retaining its complete directory and system scopes.
    pub(in crate::filesystem::identity) fn recheck_with_names(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), CatalogError> {
        for (index, slot) in self.slots.iter().enumerate() {
            let object = slot.recheck_with_names(invocation)?;
            if object != slot.object {
                return Err(CatalogError::Changed);
            }
            require_distinct_programs(&self.slots[..index], slot.slot.program(), object)?;
        }
        Ok(())
    }

    /// Retains final endpoint metadata or fresh whole-input absence after invocation closing.
    pub(in crate::filesystem::identity) fn finish_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), CatalogError> {
        for slot in &self.slots {
            slot.observation.finish_controlled(control)?;
        }
        Ok(control.checkpoint()?)
    }
}

impl super::ObservedSlot<'_> {
    fn recheck_with_names(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<Option<ObjectId>, CatalogError> {
        self.require_read_mode()?;
        self.observation.recheck_with_names(invocation)?;
        if let Some(canonical) = self.observation.canonical_path() {
            require_filename(self.slot.program(), canonical)?;
        }
        let object = match &self.observation.original {
            OriginalPath::Present { path, .. } => {
                let stat = invocation.controls().query(|| {
                    rustix::fs::fstat(path.final_entry.descriptor()).map_err(io::Error::from)
                })?;
                Some(ObjectId {
                    device: stat.st_dev,
                    inode: stat.st_ino,
                })
            }
            OriginalPath::Missing(_) => None,
        };
        self.observation.recheck_with_names(invocation)?;
        Ok(object)
    }

    fn require_read_mode(&self) -> Result<(), CatalogError> {
        if self.slot.program().metadata_class() == MetadataClass::Read
            && let OriginalPath::Present { mode, .. } = &self.observation.original
            && mode & 0o6000 != 0
        {
            return Err(SystemPathError::SetIdRead.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
