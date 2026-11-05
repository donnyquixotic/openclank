//! Missing data paths are created through checked existing native ancestors.

use std::io;
use std::path::Path;
use std::sync::Arc;

use super::{DirectoryIdentity, IdentityError, NativeDirectory, OutsideDirectory, OutsideError};

impl OutsideDirectory {
    /// Opens a data path or creates its missing private directories from a checked ancestor.
    ///
    /// The caller synchronizes the authority file and directory ancestors before publication.
    pub(crate) fn create_private_path(
        path: &Path,
        repository: &Arc<DirectoryIdentity>,
        worktree: &Arc<DirectoryIdentity>,
    ) -> Result<Self, OutsideError> {
        Self::create_private_path_with(path, repository, worktree, NativeDirectory::open)
    }

    fn create_private_path_with(
        path: &Path,
        repository: &Arc<DirectoryIdentity>,
        worktree: &Arc<DirectoryIdentity>,
        mut open: impl FnMut(&Path) -> Result<Arc<NativeDirectory>, IdentityError>,
    ) -> Result<Self, OutsideError> {
        if path.as_os_str().is_empty() {
            return Err(IdentityError::InvalidName.into());
        }
        repository.recheck()?;
        worktree.recheck()?;
        let mut missing = Vec::new();
        let mut remaining = path;
        loop {
            let existing = if remaining.as_os_str().is_empty() {
                Path::new(".")
            } else {
                remaining
            };
            match open(existing) {
                Ok(native) => {
                    let mut selected = Self::bind(native, repository, worktree)?;
                    for name in missing.into_iter().rev() {
                        selected = selected.create_private_child(name)?;
                    }
                    selected.recheck()?;
                    return Ok(selected);
                }
                Err(IdentityError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                    let name = remaining.file_name().ok_or(IdentityError::InvalidName)?;
                    missing.push(name);
                    remaining = remaining.parent().ok_or(IdentityError::InvalidName)?;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;
