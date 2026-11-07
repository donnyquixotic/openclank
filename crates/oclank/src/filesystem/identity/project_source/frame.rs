//! Project bytes and precise absence are checked inside one complete original-parent frame.

use super::{File, MAX_SOURCE_BYTES, Observation, ProjectSource, ProjectSourceError, io};
use crate::filesystem::identity::named_file::{NamedFileError, open_regular_controlled};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph::{self, CheckedDirectories};
use crate::filesystem::identity::outside::byte_comparison::{self, ComparisonError};
use rustix::fs::AtFlags;
use std::os::unix::fs::MetadataExt as _;

impl ProjectSource {
    /// Checks the original Project observation with the operation's actual controls.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), ProjectSourceError> {
        let parent = match &self.0 {
            Observation::Present { parent, .. } | Observation::Absent { parent, .. } => parent,
        };
        let equal = graph::verify_controlled(parent, control, |checked| {
            checked.require(parent)?;
            match &self.0 {
                Observation::Present { file, bytes, .. } => {
                    check_named(parent, file, &checked)?;
                    let equal = byte_comparison::compare::<MAX_SOURCE_BYTES>(file, bytes, control)
                        .map_err(comparison_error)?;
                    check_named(parent, file, &checked)?;
                    Ok(equal)
                }
                Observation::Absent { component, .. } => {
                    let exists = control.query_owner(|| {
                        match rustix::fs::statat(
                            &parent.directory().0,
                            component.name(),
                            AtFlags::SYMLINK_NOFOLLOW,
                        ) {
                            Ok(_) => Ok(true),
                            Err(rustix::io::Errno::NOENT) => Ok(false),
                            Err(error) => Err(ProjectSourceError::Io(io::Error::from(error))),
                        }
                    })?;
                    if exists {
                        return Err(ProjectSourceError::Changed);
                    }
                    Ok(true)
                }
            }
        })?;
        if !equal {
            return Err(ProjectSourceError::Changed);
        }
        Ok(())
    }
}

fn check_named(
    parent: &super::NativeDirectory,
    file: &File,
    checked: &CheckedDirectories<'_, '_>,
) -> Result<(), ProjectSourceError> {
    checked.require(parent)?;
    let selected = open_regular_controlled(
        parent.directory(),
        std::ffi::OsStr::new("config.toml"),
        checked.controls(),
    )
    .map_err(named_error)?;
    let held = checked.controls().query(|| file.metadata())?;
    let named = checked.controls().query(|| selected.metadata())?;
    if held.dev() != named.dev() || held.ino() != named.ino() {
        return Err(ProjectSourceError::Changed);
    }
    Ok(())
}

fn comparison_error(error: ComparisonError) -> ProjectSourceError {
    match error {
        ComparisonError::Native(crate::filesystem::identity::IdentityError::Io(error)) => {
            ProjectSourceError::Io(error)
        }
        ComparisonError::Native(error) => ProjectSourceError::Identity(error),
        ComparisonError::TooLarge => ProjectSourceError::TooLarge,
    }
}

fn named_error(error: NamedFileError) -> ProjectSourceError {
    match error {
        NamedFileError::Io(error) if error.kind() == io::ErrorKind::NotFound => {
            ProjectSourceError::Changed
        }
        NamedFileError::Io(error) => ProjectSourceError::Io(error),
        NamedFileError::Identity(error) => ProjectSourceError::Identity(error),
    }
}
