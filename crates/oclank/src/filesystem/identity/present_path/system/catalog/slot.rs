//! Borrowed original slot facts share local verification without owning or completing an observation.

use super::{
    CatalogError, InstallationSlot, MetadataClass, ObjectId, OriginalPath, SystemPathError,
    SystemPathMetadata, require_filename,
};
use crate::filesystem::identity::native::graph::CheckedDirectories;
use crate::filesystem::identity::procfs::entry::CheckedDescriptorNames;
use std::io;

/// Unverified slot inputs borrowed from the owning catalog's original metadata.
pub(super) struct SlotMetadata<'observation, 'source, 'kernel> {
    slot: InstallationSlot,
    observation: &'observation SystemPathMetadata<'source, 'kernel>,
}

impl<'observation, 'source, 'kernel> SlotMetadata<'observation, 'source, 'kernel> {
    /// Borrows the original observation without asserting slot association or freshness.
    pub(super) const fn new(
        slot: InstallationSlot,
        observation: &'observation SystemPathMetadata<'source, 'kernel>,
    ) -> Self {
        Self { slot, observation }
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
