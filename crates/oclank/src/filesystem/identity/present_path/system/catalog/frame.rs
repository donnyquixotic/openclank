//! All original slots retain their local checks inside one complete directory and system-facet scope.

use super::{
    CatalogError, InstallationCatalog, MetadataClass, ObjectId, OriginalPath, Procfs,
    SystemPathError, require_distinct_programs, require_filename,
};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph::{self, CheckedDirectories};
use crate::filesystem::identity::procfs::descriptor_name::DescriptorNameError;
use crate::filesystem::identity::procfs::entry::CheckedDescriptorNames;
use crate::filesystem::identity::system_directory::SystemDirectoryMetadata;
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

    /// Closes every original directory and facet before checking each slot's held alias names.
    pub(in crate::filesystem::identity) fn recheck_with_names(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), CatalogError> {
        let facets = self.system_facets(invocation.controls())?;
        graph::verify_roots_controlled(
            self.slots
                .iter()
                .flat_map(|slot| slot.observation.native_roots()),
            invocation.controls(),
            |checked| {
                check_facets(&facets, &checked)?;
                for (index, slot) in self.slots.iter().enumerate() {
                    invocation
                        .require(slot.observation.original.graph().kernel)
                        .map_err(|error| slot.observation.invocation_error(error))?;
                    let object = slot.recheck_local_within(&checked, invocation)?;
                    if object != slot.object {
                        return Err(CatalogError::Changed);
                    }
                    require_distinct_programs(&self.slots[..index], slot.slot.program(), object)?;
                }
                check_facets(&facets, &checked)
            },
        )?;
        for slot in &self.slots {
            slot.observation.original.check_held_names(invocation)?;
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

    fn system_facets(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<Vec<&SystemDirectoryMetadata>, CatalogError> {
        let mut facets: Vec<&SystemDirectoryMetadata> = Vec::new();
        for slot in &self.slots {
            control.checkpoint()?;
            for observation in &slot.observation.directories {
                if !facets
                    .iter()
                    .any(|original| std::ptr::eq(*original, observation.as_ref()))
                {
                    facets.try_reserve(1)?;
                    facets.push(observation.as_ref());
                }
            }
        }
        Ok(facets)
    }
}

impl super::ObservedSlot<'_> {
    fn recheck_local_within(
        &self,
        checked: &CheckedDirectories<'_, '_>,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<Option<ObjectId>, CatalogError> {
        self.require_read_mode()?;
        self.observation.recheck_local_within(checked, invocation)?;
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
        self.observation.recheck_local_within(checked, invocation)?;
        Ok(object)
    }

    fn require_read_mode(&self) -> Result<(), CatalogError> {
        match self.slot.program().metadata_class() {
            MetadataClass::Read => match &self.observation.original {
                OriginalPath::Present { mode, .. } if mode & 0o6000 != 0 => {
                    Err(SystemPathError::SetIdRead.into())
                }
                OriginalPath::Present { .. } | OriginalPath::Missing(_) => Ok(()),
            },
            MetadataClass::DenyOnly => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;

fn check_facets(
    facets: &[&SystemDirectoryMetadata],
    checked: &CheckedDirectories<'_, '_>,
) -> Result<(), CatalogError> {
    for facet in facets {
        facet
            .recheck_within(checked)
            .map_err(SystemPathError::from)?;
    }
    Ok(())
}
