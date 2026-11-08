//! Exact bounded locator bytes stay tied to their original named object inside one parent frame.

use super::frame::recheck_named_within;
use super::{LocatorFile, MAX_LOCATOR_BYTES, MetadataError, MetadataFile};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph;
use crate::filesystem::identity::outside::byte_comparison::{self, ComparisonError};

impl LocatorFile {
    /// Rechecks complete original locator bytes without refreshing their spelling or object.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &mut self,
        control: VerificationControl<'_>,
    ) -> Result<(), MetadataError> {
        let MetadataFile { file, parent, name } = &mut self.metadata;
        let parent = parent.as_ref();
        let name = *name;
        let bytes = &self.bytes;
        graph::verify_controlled(&parent.native, control, |checked| {
            recheck_fields(file, parent, name, bytes, &checked)
        })
    }

    /// Checks the original named locator and bounded bytes inside its exact parent frame.
    pub(in crate::filesystem::identity) fn recheck_within(
        &mut self,
        checked: &graph::CheckedDirectories<'_, '_>,
    ) -> Result<(), MetadataError> {
        let MetadataFile { file, parent, name } = &mut self.metadata;
        recheck_fields(file, parent, name, &self.bytes, checked)
    }
}

fn recheck_fields(
    file: &mut std::fs::File,
    parent: &crate::filesystem::identity::DirectoryIdentity,
    name: &str,
    bytes: &[u8],
    checked: &graph::CheckedDirectories<'_, '_>,
) -> Result<(), MetadataError> {
    let control = checked.controls();
    recheck_named_within(parent, name, file, checked)?;
    let equal = byte_comparison::compare_mut::<MAX_LOCATOR_BYTES>(file, bytes, control).map_err(
        |error| match error {
            ComparisonError::Native(crate::filesystem::identity::IdentityError::Io(error)) => {
                MetadataError::Io(error)
            }
            ComparisonError::Native(error) => MetadataError::Identity(error),
            ComparisonError::TooLarge => MetadataError::TooLarge,
        },
    )?;
    if !equal {
        return Err(MetadataError::Changed);
    }
    recheck_named_within(parent, name, file, checked)
}

#[cfg(test)]
mod tests;
