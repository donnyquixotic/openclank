//! A Git marker is inspected without following links, and absence is rechecked.

use std::io;
use std::sync::Arc;

use super::layout::{CommonGitLayout, LayoutError};
use super::linked::{LinkedError, LinkedGitLayout};
use super::{DirectoryIdentity, IdentityError};

/// Why a marker cannot preserve its original supported layout or absence.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MarkerError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Ordinary(#[from] LayoutError),
    #[error(transparent)]
    Linked(#[from] LinkedError),
    #[error("Git marker is neither a real directory nor a regular file")]
    WrongKind,
    #[error("Git marker appeared after absence was observed")]
    Appeared,
}

/// The original no-follow marker selection or a held observation of its absence.
pub(crate) enum GitMarker {
    Absent(Arc<DirectoryIdentity>),
    Ordinary(CommonGitLayout),
    Linked(Box<LinkedGitLayout>),
}

impl GitMarker {
    /// Selects a supported layout; broken and wrong-kind markers never mean absence.
    pub(crate) fn open(directory: &Arc<DirectoryIdentity>) -> Result<Self, MarkerError> {
        match directory.directory().0.symlink_metadata(".git") {
            Ok(metadata) if metadata.is_dir() => CommonGitLayout::open(directory)
                .map(Self::Ordinary)
                .map_err(Into::into),
            Ok(metadata) if metadata.is_file() => LinkedGitLayout::open(directory)
                .map(Box::new)
                .map(Self::Linked)
                .map_err(Into::into),
            Ok(_) => Err(MarkerError::WrongKind),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                directory.recheck()?;
                Ok(Self::Absent(Arc::clone(directory)))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Rechecks the selected layout or the same directory's continued marker absence.
    pub(crate) fn recheck(&mut self) -> Result<(), MarkerError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(super::native::control::VerificationControl::unbounded())
        }
        #[cfg(not(target_os = "linux"))]
        self.recheck_cold()
    }

    #[cfg(not(target_os = "linux"))]
    fn recheck_cold(&mut self) -> Result<(), MarkerError> {
        match self {
            Self::Absent(directory) => {
                directory.recheck()?;
                match directory.directory().0.symlink_metadata(".git") {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        directory.recheck()?;
                        Ok(())
                    }
                    Err(error) => Err(error.into()),
                    Ok(_) => Err(MarkerError::Appeared),
                }
            }
            Self::Ordinary(selected) => selected.recheck().map_err(Into::into),
            Self::Linked(selected) => selected.recheck().map_err(Into::into),
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

#[cfg(target_os = "linux")]
mod frame;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) use frame::MarkerVerification;
