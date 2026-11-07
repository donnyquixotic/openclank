//! An ordinary main Git directory is proved without evaluating its contents.

use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::sync::Arc;

use super::metadata::{MetadataError, MetadataFile, MetadataKind};
use super::{DirectoryIdentity, IdentityError};

/// Why a selected main repository cannot supply the supported ordinary layout.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LayoutError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Metadata(#[from] MetadataError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("unsupported main Git directory layout")]
    Unsupported,
}

/// Held objects for a real main repository's direct `.git` directory.
pub(crate) struct CommonGitLayout {
    repository: Arc<DirectoryIdentity>,
    git: Arc<DirectoryIdentity>,
    objects: Arc<DirectoryIdentity>,
    head: MetadataFile,
    config: MetadataFile,
}

impl CommonGitLayout {
    /// Selects only a direct ordinary `.git` directory with the required markers.
    pub(crate) fn open(repository: &Arc<DirectoryIdentity>) -> Result<Self, LayoutError> {
        let git = repository.open_child(OsStr::new(".git"))?;
        let expected = Path::new(repository.recorded_path()).join(".git");
        if OsStr::new(git.recorded_path()) != expected.as_os_str() {
            return Err(LayoutError::Unsupported);
        }
        let objects = git.open_child(OsStr::new("objects"))?;
        let head = MetadataFile::open(&git, MetadataKind::Head)?;
        let config = MetadataFile::open(&git, MetadataKind::Config)?;
        let selected = Self {
            repository: Arc::clone(repository),
            git,
            objects,
            head,
            config,
        };
        selected.recheck()?;
        Ok(selected)
    }

    /// Borrows the selected repository root for later binding validation.
    pub(crate) const fn repository(&self) -> &Arc<DirectoryIdentity> {
        &self.repository
    }

    /// Borrows the common directory for later confined private-directory selection.
    pub(crate) const fn git(&self) -> &Arc<DirectoryIdentity> {
        &self.git
    }

    /// Rechecks all retained objects and the absence of a common-directory locator.
    pub(crate) fn recheck(&self) -> Result<(), LayoutError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(super::native::control::VerificationControl::unbounded())
        }
        #[cfg(not(target_os = "linux"))]
        self.recheck_cold()
    }

    #[cfg(not(target_os = "linux"))]
    fn recheck_cold(&self) -> Result<(), LayoutError> {
        self.objects.recheck()?;
        self.head.recheck()?;
        self.config.recheck()?;
        match self.git.directory().0.symlink_metadata("commondir") {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
            Ok(_) => Err(LayoutError::Unsupported),
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

#[cfg(target_os = "linux")]
mod frame;
