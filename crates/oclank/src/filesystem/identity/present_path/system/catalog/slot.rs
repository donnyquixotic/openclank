//! Unverified slot associations release physical projections only after complete original metadata closing.

use super::{
    CatalogError, InstallationSlot, MetadataClass, ObjectId, OriginalPath, Procfs, SystemPathError,
    SystemPathMetadata, require_filename,
};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph::{self, CheckedDirectories};
use crate::filesystem::identity::procfs::descriptor_name::DescriptorNameError;
use crate::filesystem::identity::procfs::entry::CheckedDescriptorNames;
use std::io;

/// Borrowed unverified input to the fixed slot-acquisition owner; it carries no successful check.
pub(in crate::filesystem::identity) struct SlotMetadata<'observation, 'source, 'kernel> {
    slot: InstallationSlot,
    observation: &'observation SystemPathMetadata<'source, 'kernel>,
}

enum FrameError {
    Native(IdentityError),
    Slot(CatalogError),
}

impl From<IdentityError> for FrameError {
    fn from(error: IdentityError) -> Self {
        Self::Native(error)
    }
}

impl<'observation, 'source, 'kernel> SlotMetadata<'observation, 'source, 'kernel> {
    /// Borrows the original observation without asserting slot association or freshness.
    pub(super) const fn new(
        slot: InstallationSlot,
        observation: &'observation SystemPathMetadata<'source, 'kernel>,
    ) -> Self {
        Self { slot, observation }
    }

    /// Rejects foreign original invocation, literal and profile roles before performing native I/O.
    pub(in crate::filesystem::identity) fn require_context(
        &self,
        kernel: &Procfs,
        control: VerificationControl<'_>,
    ) -> Result<(), CatalogError> {
        control.checkpoint()?;
        if !std::ptr::eq(self.observation.original.graph().kernel, kernel)
            || self.observation.source().as_str() != self.slot.literal()?.as_str()
        {
            return Err(CatalogError::Changed);
        }
        self.observation
            .require_directory_roles()
            .map_err(SystemPathError::from)?;
        Ok(())
    }

    /// Retains the original whole-input missing query before invocation opening.
    pub(in crate::filesystem::identity) fn require_initial_source(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), CatalogError> {
        Ok(self.observation.require_initial_source(control)?)
    }

    /// Routes invocation failures through the original present or missing observation.
    pub(in crate::filesystem::identity) fn invocation_error(
        &self,
        error: DescriptorNameError,
    ) -> CatalogError {
        self.observation.invocation_error(error).into()
    }

    /// Closes every original directory and system facet before final held names.
    pub(in crate::filesystem::identity) fn observe_with_names(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<Option<ObjectId>, CatalogError> {
        invocation
            .require(self.observation.original.graph().kernel)
            .map_err(|error| self.invocation_error(error))?;
        let object = graph::verify_roots_controlled(
            self.observation.native_roots(),
            invocation.controls(),
            |checked| {
                self.check_facets(&checked).map_err(FrameError::Slot)?;
                self.require_read_mode().map_err(FrameError::Slot)?;
                let object = self
                    .recheck_local_within(&checked, invocation)
                    .map_err(FrameError::Slot)?;
                self.check_facets(&checked).map_err(FrameError::Slot)?;
                Ok::<_, FrameError>(object)
            },
        )
        .map_err(|error| match error {
            FrameError::Native(error) => CatalogError::from(self.observation.native_error(error)),
            FrameError::Slot(error) => error,
        })?;
        self.observation.original.check_held_names(invocation)?;
        Ok(object)
    }

    /// Keeps the original final endpoint or whole-input missing tail after invocation closing.
    pub(in crate::filesystem::identity) fn finish_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), CatalogError> {
        self.observation.finish_controlled(control)?;
        Ok(control.checkpoint()?)
    }

    fn check_facets(&self, checked: &CheckedDirectories<'_, '_>) -> Result<(), CatalogError> {
        for facet in &self.observation.directories {
            facet
                .recheck_within(checked)
                .map_err(SystemPathError::from)?;
        }
        Ok(())
    }

    /// Retains both complete local cuts around the actual physical query and filename rule.
    pub(super) fn recheck_local_within(
        &self,
        checked: &CheckedDirectories<'_, '_>,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<Option<ObjectId>, CatalogError> {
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

    /// Applies the original read/deny class without changing the captured file mode.
    pub(super) fn require_read_mode(&self) -> Result<(), CatalogError> {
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
