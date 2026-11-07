//! Fixed original file facts run only within their complete original private namespace frame.

use super::{PrivateError, PrivateFile, PrivateFileError, native::open_regular_controlled};
use crate::filesystem::identity::outside::private::CheckedPrivateDirectory;
use std::io;
use std::os::unix::fs::MetadataExt as _;

impl PrivateFile {
    /// Repeats the original name, object and private-file profile under the owning frame's controls.
    pub(in crate::filesystem::identity::outside) fn recheck_within(
        &self,
        checked: &CheckedPrivateDirectory<'_, '_>,
    ) -> Result<(), PrivateFileError> {
        checked.require(&self.parent)?;
        let selected = open_regular_controlled(
            self.parent.outside().native.directory(),
            &self.name,
            checked.controls(),
        )
        .map_err(missing)?;
        let held = checked.controls().query(|| self.file.metadata())?;
        let named = checked.controls().query(|| selected.metadata())?;
        if held.dev() != named.dev() || held.ino() != named.ino() {
            return Err(PrivateFileError::Changed);
        }
        self.parent
            .principal()
            .check_file_controlled(&self.file, checked.controls())
            .map_err(PrivateError::from)?;
        Ok(())
    }
}

fn missing(error: PrivateFileError) -> PrivateFileError {
    match error {
        PrivateFileError::Io(error) if error.kind() == io::ErrorKind::NotFound => {
            PrivateFileError::Changed
        }
        error => error,
    }
}
