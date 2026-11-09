//! Trusted source snapshots retain bounded original bytes or exact checked absence.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Seek};
use std::sync::Arc;

use super::private::{PrivateDirectory, PrivateError};
use super::private_file::{PrivateFile, PrivateFileError};

/// The raw input bound, independent of the effective policy's encoded size limit.
pub(crate) use oclank_core::permissions::MAX_POLICY_SOURCE_BYTES as MAX_SOURCE_BYTES;

/// Why a trusted source cannot retain its original observation.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SourceSnapshotError {
    #[error(transparent)]
    File(#[from] PrivateFileError),
    #[error(transparent)]
    Directory(#[from] PrivateError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("original source observation changed")]
    Changed,
    #[error("raw source exceeds 1 MiB")]
    TooLarge,
}

enum Observation {
    Present {
        file: PrivateFile,
        bytes: Vec<u8>,
    },
    Absent {
        parent: Arc<PrivateDirectory>,
        name: OsString,
    },
}

/// One unparsed trusted observation; complete locked source validation remains required.
pub(crate) struct SourceSnapshot(Observation);

impl SourceSnapshot {
    /// Reads a checked private source or retains its exact initial native absence.
    pub(crate) fn open(
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
    ) -> Result<Self, SourceSnapshotError> {
        let observation = match PrivateFile::open(parent, name) {
            Ok(file) => {
                let bytes = read_checked(&file, read_body)?;
                Observation::Present { file, bytes }
            }
            Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                Observation::Absent {
                    parent: Arc::clone(parent),
                    name: name.to_owned(),
                }
            }
            Err(error) => return Err(error.into()),
        };
        let mut selected = Self(observation);
        selected.recheck()?;
        Ok(selected)
    }

    /// Borrows original raw bytes, with `None` representing checked absence rather than empty input.
    ///
    /// Callers recheck the complete locked source set before parsing or using these bytes.
    pub(crate) fn bytes(&self) -> Option<&[u8]> {
        match &self.0 {
            Observation::Present { bytes, .. } => Some(bytes),
            Observation::Absent { .. } => None,
        }
    }

    /// Repeats the original name, protection and exact-byte or missing-component proof.
    pub(crate) fn recheck(&mut self) -> Result<(), SourceSnapshotError> {
        match &self.0 {
            Observation::Present { file, bytes } => {
                #[cfg(target_os = "linux")]
                {
                    file.parent().verify_source_bytes(
                        file,
                        bytes,
                        crate::filesystem::identity::native::control::VerificationControl::unbounded(),
                    )
                }
                #[cfg(not(target_os = "linux"))]
                {
                    if read_checked(file, read_body)? != *bytes {
                        return Err(SourceSnapshotError::Changed);
                    }
                    Ok(())
                }
            }
            Observation::Absent { parent, name } => {
                #[cfg(target_os = "linux")]
                {
                    parent.verify_source_absence(
                        name,
                        crate::filesystem::identity::native::control::VerificationControl::unbounded(),
                    )
                }
                #[cfg(not(target_os = "linux"))]
                check_absent(parent, || {
                    parent
                        .outside()
                        .native
                        .directory()
                        .0
                        .symlink_metadata(name)
                        .map(|_| ())
                })
            }
        }
    }

    /// Repeats present-file and complete namespace-ancestor durability without caching success.
    ///
    /// Surrounding binding/rules locks and all other source observations remain caller obligations.
    pub(crate) fn sync_durable(&mut self) -> Result<(), SourceSnapshotError> {
        self.sync_with(PrivateFile::sync_all, PrivateDirectory::sync_ancestors)
    }

    fn sync_with(
        &mut self,
        file_sync: impl FnOnce(&PrivateFile) -> Result<(), PrivateFileError>,
        parent_sync: impl FnOnce(&PrivateDirectory) -> Result<(), PrivateError>,
    ) -> Result<(), SourceSnapshotError> {
        self.recheck()?;
        if let Observation::Present { file, .. } = &self.0 {
            file_sync(file)?;
        }
        self.recheck()?;
        let parent = match &self.0 {
            Observation::Present { file, .. } => file.parent(),
            Observation::Absent { parent, .. } => parent,
        };
        parent_sync(parent)?;
        self.recheck()
    }
}

fn check_absent(
    parent: &PrivateDirectory,
    lookup: impl FnOnce() -> io::Result<()>,
) -> Result<(), SourceSnapshotError> {
    parent.recheck()?;
    check_absent_query(lookup)?;
    parent.recheck()?;
    Ok(())
}

fn check_absent_query(lookup: impl FnOnce() -> io::Result<()>) -> Result<(), SourceSnapshotError> {
    match lookup() {
        Ok(()) => Err(SourceSnapshotError::Changed),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn read_checked(
    file: &PrivateFile,
    read: impl FnOnce(&File) -> Result<Vec<u8>, SourceSnapshotError>,
) -> Result<Vec<u8>, SourceSnapshotError> {
    file.recheck()?;
    let bytes = read(file.file())?;
    file.recheck()?;
    Ok(bytes)
}

fn read_body(file: &File) -> Result<Vec<u8>, SourceSnapshotError> {
    let mut borrowed = file;
    read_bytes(&mut borrowed)
}

fn read_bytes(reader: &mut (impl Read + Seek)) -> Result<Vec<u8>, SourceSnapshotError> {
    reader.rewind()?;
    let mut bytes = Vec::new();
    reader
        .take(MAX_SOURCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(SourceSnapshotError::TooLarge);
    }
    Ok(bytes)
}

pub(crate) mod pending;

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity::outside) mod frame;
