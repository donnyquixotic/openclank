//! Bounded association bytes retain native evidence without granting binding authority.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::Path;
use std::sync::Arc;

use oclank_core::permissions::MAX_REPOSITORY_BINDING_BYTES;

use super::{IdentityError, OutsideDirectory, OutsideError};
use crate::filesystem::identity::{native::require_child_name, same_file};

/// Why an association snapshot cannot supply its original native evidence.
#[derive(Debug, thiserror::Error)]
pub(crate) enum BindingFileError {
    #[error(transparent)]
    Outside(#[from] OutsideError),
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("association file identity or contents changed")]
    Changed,
    #[error("association file exceeds 128 KiB")]
    TooLarge,
}

/// Untrusted original association bytes tied to a retained no-follow regular file.
pub(crate) struct BindingFile {
    file: File,
    parent: Arc<OutsideDirectory>,
    name: OsString,
    bytes: Vec<u8>,
}

impl BindingFile {
    /// Reads one native child without parsing or establishing binding authority.
    pub(crate) fn open(
        parent: &Arc<OutsideDirectory>,
        name: &OsStr,
    ) -> Result<Self, BindingFileError> {
        require_child_name(name)?;
        parent.recheck()?;
        let mut file = parent.native.directory().open_regular(Path::new(name))?;
        let bytes = read_bytes(&mut file)?;
        let mut selected = Self {
            file,
            parent: Arc::clone(parent),
            name: name.to_owned(),
            bytes,
        };
        selected.recheck()?;
        Ok(selected)
    }

    /// Borrows original untrusted bytes; integrity and binding validation remain required.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Rechecks the original file, bytes and outside parent selections together.
    pub(crate) fn recheck(&mut self) -> Result<(), BindingFileError> {
        self.check_selection()?;
        if read_bytes(&mut self.file)? != self.bytes {
            return Err(BindingFileError::Changed);
        }
        self.check_selection()
    }

    /// Synchronizes the retained file while preserving original evidence and errors.
    ///
    /// This does not synchronize directory ancestors or establish binding authority.
    pub(crate) fn sync_all(&mut self) -> Result<(), BindingFileError> {
        self.sync_with(File::sync_all)
    }

    fn sync_with(
        &mut self,
        synchronize: impl FnOnce(&File) -> io::Result<()>,
    ) -> Result<(), BindingFileError> {
        self.recheck()?;
        synchronize(&self.file)?;
        self.recheck()
    }

    fn check_selection(&self) -> Result<(), BindingFileError> {
        self.parent.recheck()?;
        let selected = self
            .parent
            .native
            .directory()
            .open_regular(Path::new(&self.name))?;
        if !same_file(&self.file, &selected)? {
            return Err(BindingFileError::Changed);
        }
        self.parent.recheck()?;
        Ok(())
    }
}

fn read_bytes<R: Read + Seek>(file: &mut R) -> Result<Vec<u8>, BindingFileError> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(MAX_REPOSITORY_BINDING_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_REPOSITORY_BINDING_BYTES {
        return Err(BindingFileError::TooLarge);
    }
    Ok(bytes)
}

#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "Unsupported native protection cannot construct a protected snapshot"
    )
)]
pub(crate) mod protected;

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;
