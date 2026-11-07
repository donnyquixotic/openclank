//! File-profile acquisition retains both local path cuts inside complete original metadata guards.

use std::io;

use super::{SystemPathError, require_file_metadata};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::entry::EntryError;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph;
use crate::filesystem::identity::present_path::{PresentPath, PresentPathError};
use crate::filesystem::identity::procfs::entry::CheckedDescriptorNames;

enum FrameError {
    Native(IdentityError),
    File(SystemPathError),
}

impl From<IdentityError> for FrameError {
    fn from(error: IdentityError) -> Self {
        Self::Native(error)
    }
}

impl PresentPath<'_, '_> {
    /// Rejects a separately captured invocation before file-profile acquisition performs I/O.
    pub(in crate::filesystem::identity) fn require_file_invocation(
        &self,
        kernel: &crate::filesystem::identity::procfs::Procfs,
    ) -> Result<(), SystemPathError> {
        if !std::ptr::eq(self.graph.kernel, kernel) {
            return Err(PresentPathError::from(EntryError::Changed).into());
        }
        Ok(())
    }

    /// Collects only the fixed file profile, closing the complete original route before returning.
    pub(in crate::filesystem::identity) fn observe_file_with_names(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<u32, SystemPathError> {
        invocation
            .require(self.graph.kernel)
            .map_err(EntryError::from)
            .map_err(PresentPathError::from)?;
        let roots = self
            .graph
            .native_roots()
            .chain([self.final_entry.native_parent()]);
        let mode = graph::verify_roots_controlled(roots, invocation.controls(), |checked| {
            self.recheck_facts_within(&checked, invocation)
                .map_err(SystemPathError::from)
                .map_err(FrameError::File)?;
            let mode = self
                .observe_file_controlled(invocation.controls())
                .map_err(FrameError::File)?;
            self.recheck_facts_within(&checked, invocation)
                .map_err(SystemPathError::from)
                .map_err(FrameError::File)?;
            Ok::<_, FrameError>(mode)
        })
        .map_err(|error| match error {
            FrameError::Native(error) => SystemPathError::from(PresentPathError::from(error)),
            FrameError::File(error) => error,
        })?;
        self.check_held_names_within(invocation)?;
        Ok(mode)
    }

    fn observe_file_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<u32, SystemPathError> {
        let fd = self.final_entry.descriptor();
        let filesystem = control
            .query(|| rustix::fs::fstatfs(fd).map_err(io::Error::from))
            .map_err(super::frame::file_query_error)?;
        if filesystem.f_type != 0xef53 {
            return Err(SystemPathError::UnsupportedFile);
        }
        let metadata = control
            .query(|| rustix::fs::fstat(fd).map_err(io::Error::from))
            .map_err(super::frame::file_query_error)?;
        require_file_metadata(&metadata)?;
        Ok(metadata.st_mode)
    }
}

#[cfg(test)]
mod tests;
