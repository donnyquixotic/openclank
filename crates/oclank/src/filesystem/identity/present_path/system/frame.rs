//! Original system facets bracket fixed path facts within one complete metadata owner scope.

use super::{
    OriginalPath, SystemDirectoryError, SystemPathError, SystemPathMetadata, check_links,
    require_file_metadata,
};
use crate::filesystem::identity::kernel_target::KernelTargetError;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph::{self, CheckedDirectories};
use crate::filesystem::identity::present_path::missing::MissingPathError;
use crate::filesystem::identity::present_path::{PresentPath, PresentPathError};
use crate::filesystem::identity::procfs::descriptor_name::DescriptorNameError;
use crate::filesystem::identity::procfs::entry::CheckedDescriptorNames;
use crate::filesystem::identity::symlink::SymlinkMetadata;
use crate::filesystem::identity::{IdentityError, entry::EntryError};
use std::io;

// The enclosing original path owns native graph errors; local system predicates keep their seam.
enum FrameError {
    Native(IdentityError),
    Owner(SystemPathError),
}

impl From<IdentityError> for FrameError {
    fn from(error: IdentityError) -> Self {
        Self::Native(error)
    }
}

impl OriginalPath<'_, '_> {
    fn path_error(&self, error: PresentPathError) -> SystemPathError {
        match self {
            Self::Present { .. } => error.into(),
            Self::Missing(_) => MissingPathError::from(error).into(),
        }
    }

    fn recheck_facts_within(
        &self,
        checked: &CheckedDirectories<'_, '_>,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), SystemPathError> {
        match self {
            Self::Present { path, mode } => {
                path.recheck_facts_within(checked, invocation)?;
                check_file_controlled(path, *mode, invocation.controls())
            }
            Self::Missing(path) => path
                .recheck_facts_within(checked, invocation)
                .map_err(MissingPathError::from)
                .map_err(SystemPathError::from),
        }
    }

    /// Rechecks original alias and final-entry names after directory closing.
    pub(super) fn check_held_names(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), SystemPathError> {
        let result = match self {
            Self::Present { path, .. } => path.check_held_names_within(invocation),
            Self::Missing(path) => path.graph().check_held_names(invocation),
        };
        result.map_err(|error| self.path_error(error))
    }
}

impl SystemPathMetadata<'_, '_> {
    /// Preserves the original present or missing path owner for shared native graph failures.
    pub(super) fn native_error(&self, error: IdentityError) -> SystemPathError {
        self.original.path_error(error.into())
    }
    /// Retains the initial whole-input missing query without supplying ordinary absence.
    pub(in crate::filesystem::identity) fn require_initial_source(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), SystemPathError> {
        match &self.original {
            OriginalPath::Present { .. } => control
                .checkpoint()
                .map_err(KernelTargetError::from)
                .map_err(PresentPathError::from)
                .map_err(SystemPathError::from),
            OriginalPath::Missing(path) => Ok(path.require_missing_controlled(control)?),
        }
    }

    /// Attributes invocation failures through the original present or missing path owner.
    pub(in crate::filesystem::identity) fn invocation_error(
        &self,
        error: DescriptorNameError,
    ) -> SystemPathError {
        match &self.original {
            OriginalPath::Present { .. } => {
                PresentPathError::from(KernelTargetError::from(error)).into()
            }
            OriginalPath::Missing(_) => self.original.path_error(EntryError::from(error).into()),
        }
    }

    /// Closes all original directory and system-profile obligations before final held names.
    pub(in crate::filesystem::identity) fn recheck_with_names(
        &self,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), SystemPathError> {
        let route = self.original.graph();
        invocation
            .require(route.kernel)
            .map_err(EntryError::from)
            .map_err(|error| self.original.path_error(error.into()))?;
        self.require_directory_roles()?;
        graph::verify_roots_controlled(self.native_roots(), invocation.controls(), |checked| {
            self.recheck_directories_within(&checked)
                .map_err(FrameError::Owner)?;
            self.recheck_local_within(&checked, invocation)
                .map_err(FrameError::Owner)?;
            self.recheck_directories_within(&checked)
                .map_err(FrameError::Owner)
        })
        .map_err(|error| match error {
            FrameError::Native(error) => self.native_error(error),
            FrameError::Owner(error) => error,
        })?;
        self.original.check_held_names(invocation)
    }

    /// Preserves the original endpoint metadata or whole missing lookup after invocation closing.
    pub(in crate::filesystem::identity) fn finish_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), SystemPathError> {
        match &self.original {
            OriginalPath::Present { path, .. } => {
                path.check_held_endpoint_metadata(control)?;
                control
                    .checkpoint()
                    .map_err(KernelTargetError::from)
                    .map_err(PresentPathError::from)?;
                Ok(())
            }
            OriginalPath::Missing(path) => Ok(path.require_missing_controlled(control)?),
        }
    }

    /// Requires each system stamp's exact original route allocation in the original order.
    pub(super) fn require_directory_roles(&self) -> Result<(), SystemDirectoryError> {
        let route = self.original.graph();
        if self.directories.len() != route.directories.len() + 1 {
            return Err(SystemDirectoryError::Changed);
        }
        for (subject, original) in self
            .directories
            .iter()
            .zip(std::iter::once(&route.root).chain(&route.directories))
        {
            if !std::ptr::eq(subject.original_directory(), original.as_ref()) {
                return Err(SystemDirectoryError::Changed);
            }
        }
        Ok(())
    }

    fn recheck_directories_within(
        &self,
        checked: &CheckedDirectories<'_, '_>,
    ) -> Result<(), SystemPathError> {
        for directory in &self.directories {
            directory.recheck_within(checked)?;
        }
        Ok(())
    }

    /// Enumerates every retained route selection and the independently selected final entry parent.
    pub(super) fn native_roots(&self) -> impl Iterator<Item = &super::super::NativeDirectory> {
        let final_parent = match &self.original {
            OriginalPath::Present { path, .. } => Some(path.final_entry.native_parent()),
            OriginalPath::Missing(_) => None,
        };
        self.original.graph().native_roots().chain(final_parent)
    }

    /// Retains complete alias, entry, absence, file and link-owner facts in an enclosing graph.
    pub(super) fn recheck_local_within(
        &self,
        checked: &CheckedDirectories<'_, '_>,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), SystemPathError> {
        self.original.recheck_facts_within(checked, invocation)?;
        check_links(self.original.graph(), SymlinkMetadata::owner_uid)
    }
}

fn check_file_controlled(
    path: &PresentPath<'_, '_>,
    original_mode: u32,
    control: VerificationControl<'_>,
) -> Result<(), SystemPathError> {
    let fd = path.final_entry.descriptor();
    let filesystem = control
        .query(|| rustix::fs::fstatfs(fd).map_err(io::Error::from))
        .map_err(file_query_error)?;
    if filesystem.f_type != 0xef53 {
        return Err(SystemPathError::UnsupportedFile);
    }
    let metadata = control
        .query(|| rustix::fs::fstat(fd).map_err(io::Error::from))
        .map_err(file_query_error)?;
    require_file_metadata(&metadata)?;
    if metadata.st_mode != original_mode {
        return Err(SystemPathError::Changed);
    }
    Ok(())
}

pub(super) fn file_query_error(error: IdentityError) -> SystemPathError {
    match error {
        IdentityError::Io(error) => error.into(),
        other => PresentPathError::from(other).into(),
    }
}

#[cfg(test)]
mod tests;
