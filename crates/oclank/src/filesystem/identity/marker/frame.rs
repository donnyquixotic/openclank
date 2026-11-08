//! Original marker absences close their full native parent graph; selected layouts retain actual controls.

use super::{GitMarker, MarkerError, io};
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::layout::CommonGitLayout;
use crate::filesystem::identity::linked::LinkedVerification;
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::native::{control::VerificationControl, graph};
use rustix::fs::AtFlags;

/// Original marker inputs, with exclusive locator readers and no completed verification state.
pub(in crate::filesystem::identity) enum MarkerVerification<'observations> {
    Absent(&'observations DirectoryIdentity),
    Ordinary(&'observations CommonGitLayout),
    Linked(LinkedVerification<'observations>),
}

impl GitMarker {
    /// Borrows the exact original marker variant without reclassifying it.
    pub(in crate::filesystem::identity) fn verification(&mut self) -> MarkerVerification<'_> {
        match self {
            Self::Absent(directory) => MarkerVerification::Absent(directory),
            Self::Ordinary(selected) => MarkerVerification::Ordinary(selected),
            Self::Linked(selected) => MarkerVerification::Linked(selected.verification()),
        }
    }

    /// Checks the original marker variant without reclassifying an observed absence.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &mut self,
        control: VerificationControl<'_>,
    ) -> Result<(), MarkerError> {
        control.checkpoint()?;
        match self {
            Self::Absent(directory) => {
                graph::verify_controlled(&directory.native, control, |checked| {
                    MarkerVerification::Absent(directory).recheck_within(&checked)
                })
            }
            Self::Ordinary(selected) => selected.recheck_controlled(control).map_err(Into::into),
            Self::Linked(selected) => selected.recheck_controlled(control).map_err(Into::into),
        }
    }
}

impl<'observations> MarkerVerification<'observations> {
    /// Borrows the fixed complete directory roots of the original selected marker variant.
    pub(in crate::filesystem::identity) fn original_directories(
        &self,
    ) -> [Option<&'observations NativeDirectory>; 7] {
        match self {
            Self::Absent(directory) => [
                Some(directory.native.as_ref()),
                None,
                None,
                None,
                None,
                None,
                None,
            ],
            Self::Ordinary(selected) => {
                let [repository, git, objects] = selected.original_directories();
                [
                    Some(repository),
                    Some(git),
                    Some(objects),
                    None,
                    None,
                    None,
                    None,
                ]
            }
            Self::Linked(selected) => selected.original_directories().map(Some),
        }
    }

    /// Requires exact original locator and metadata roles before native work.
    pub(in crate::filesystem::identity) fn require_roles(&self) -> Result<(), MarkerError> {
        match self {
            Self::Absent(_) => Ok(()),
            Self::Ordinary(selected) => selected.require_markers().map_err(Into::into),
            Self::Linked(selected) => selected.require_roles().map_err(Into::into),
        }
    }

    /// Borrows the original represented repository and common directory, when selected.
    pub(in crate::filesystem::identity) fn shared_roots(
        &self,
    ) -> Option<[&'observations DirectoryIdentity; 2]> {
        match self {
            Self::Absent(_) => None,
            Self::Ordinary(selected) => {
                Some([selected.repository().as_ref(), selected.git().as_ref()])
            }
            Self::Linked(selected) => Some(selected.shared_roots()),
        }
    }

    /// Checks original leaves and relationships inside this marker's complete directory frame.
    pub(in crate::filesystem::identity) fn recheck_within(
        &mut self,
        checked: &graph::CheckedDirectories<'_, '_>,
    ) -> Result<(), MarkerError> {
        match self {
            Self::Absent(directory) => {
                let control = checked.controls();
                checked.require(&directory.native)?;
                let exists = control.query_owner(|| {
                    match rustix::fs::statat(
                        &directory.directory().0,
                        ".git",
                        AtFlags::SYMLINK_NOFOLLOW,
                    ) {
                        Ok(_) => Ok(true),
                        Err(rustix::io::Errno::NOENT) => Ok(false),
                        Err(error) => Err(MarkerError::Io(io::Error::from(error))),
                    }
                })?;
                if exists {
                    return Err(MarkerError::Appeared);
                }
                Ok(())
            }
            Self::Ordinary(selected) => selected.recheck_within(checked).map_err(Into::into),
            Self::Linked(selected) => selected.recheck_within(checked).map_err(Into::into),
        }
    }
}

#[cfg(test)]
mod tests;
