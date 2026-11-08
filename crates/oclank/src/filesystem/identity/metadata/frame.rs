//! Opaque metadata files check their original named object inside a complete original-parent frame.

use super::{DirectoryIdentity, File, MetadataError, MetadataFile};
use crate::filesystem::identity::named_file::{NamedFileError, open_regular_controlled};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph::{self, CheckedDirectories};
use std::ffi::OsStr;
use std::os::unix::fs::MetadataExt as _;

impl MetadataFile {
    /// Rechecks the original parent and regular object without reading a layout-marker body.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), MetadataError> {
        graph::verify_controlled(&self.parent.native, control, |checked| {
            self.recheck_within(&checked)
        })
    }

    /// Checks this original named object within its exact original parent frame.
    pub(in crate::filesystem::identity) fn recheck_within(
        &self,
        checked: &CheckedDirectories<'_, '_>,
    ) -> Result<(), MetadataError> {
        recheck_named_within(&self.parent, self.name, &self.file, checked)
    }
}

/// Checks original named-file fields whose reader may be exclusively borrowed by the locator owner.
pub(super) fn recheck_named_within(
    parent: &DirectoryIdentity,
    name: &str,
    file: &File,
    checked: &CheckedDirectories<'_, '_>,
) -> Result<(), MetadataError> {
    checked.require(&parent.native)?;
    let selected =
        open_regular_controlled(parent.directory(), OsStr::new(name), checked.controls()).map_err(
            |error| match error {
                NamedFileError::OpenIo(error) | NamedFileError::MetadataIo(error) => {
                    MetadataError::Io(error)
                }
                NamedFileError::Identity(error) => MetadataError::Identity(error),
            },
        )?;
    let held = checked.controls().query(|| file.metadata())?;
    let named = checked.controls().query(|| selected.metadata())?;
    if held.dev() != named.dev() || held.ino() != named.ino() {
        return Err(MetadataError::Changed);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
