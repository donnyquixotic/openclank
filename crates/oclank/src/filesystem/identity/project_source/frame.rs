//! Project bytes and precise absence are checked inside one complete original-parent frame.

use super::{File, MAX_SOURCE_BYTES, Observation, ProjectSource, ProjectSourceError, io};
use crate::filesystem::identity::named_file::{NamedFileError, open_regular_controlled};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph::{self, CheckedDirectories};
use crate::filesystem::identity::outside::byte_comparison::{self, ComparisonError};
use rustix::fs::AtFlags;
use std::os::unix::fs::MetadataExt as _;

/// Original confined parent and exclusive body reader, without a completed native check.
pub(in crate::filesystem::identity) struct ProjectVerification<'observations> {
    parent: &'observations super::NativeDirectory,
    leaf: ProjectLeaf<'observations>,
}

enum ProjectLeaf<'observations> {
    Present {
        file: &'observations mut File,
        bytes: &'observations [u8],
    },
    Absent(super::Component),
}

impl ProjectSource {
    /// Borrows disjoint original parent and exclusive byte-reader inputs without native work.
    pub(in crate::filesystem::identity) fn verification(&mut self) -> ProjectVerification<'_> {
        match &mut self.0 {
            Observation::Present {
                parent,
                file,
                bytes,
            } => ProjectVerification {
                parent,
                leaf: ProjectLeaf::Present { file, bytes },
            },
            Observation::Absent { parent, component } => ProjectVerification {
                parent,
                leaf: ProjectLeaf::Absent(*component),
            },
        }
    }

    /// Checks the original Project observation with the operation's actual controls.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &mut self,
        control: VerificationControl<'_>,
    ) -> Result<(), ProjectSourceError> {
        let mut inputs = self.verification();
        let equal = graph::verify_controlled(inputs.parent(), control, |checked| {
            inputs.recheck_within(&checked)
        })?;
        if !equal {
            return Err(ProjectSourceError::Changed);
        }
        Ok(())
    }
}

impl<'observations> ProjectVerification<'observations> {
    /// Borrows the original confined parent independently of the exclusive body reader.
    pub(in crate::filesystem::identity) const fn parent(
        &self,
    ) -> &'observations super::NativeDirectory {
        self.parent
    }

    /// Checks original Project bytes or precise absence within the complete owner's frame.
    pub(in crate::filesystem::identity) fn recheck_within(
        &mut self,
        checked: &CheckedDirectories<'_, '_>,
    ) -> Result<bool, ProjectSourceError> {
        let parent = self.parent;
        checked.require(parent)?;
        match &mut self.leaf {
            ProjectLeaf::Present { file, bytes } => {
                check_named(parent, file, checked)?;
                let equal = byte_comparison::compare_mut::<MAX_SOURCE_BYTES>(
                    file,
                    bytes,
                    checked.controls(),
                )
                .map_err(comparison_error)?;
                check_named(parent, file, checked)?;
                Ok(equal)
            }
            ProjectLeaf::Absent(component) => {
                let exists = checked.controls().query_owner(|| {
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
        NamedFileError::OpenIo(error) if error.kind() == io::ErrorKind::NotFound => {
            ProjectSourceError::Changed
        }
        NamedFileError::OpenIo(error) | NamedFileError::MetadataIo(error) => {
            ProjectSourceError::Io(error)
        }
        NamedFileError::Identity(error) => ProjectSourceError::Identity(error),
    }
}

#[cfg(test)]
#[test]
fn project_frame_distinguishes_open_and_kind_metadata_missing_even_after_late_cancel() {
    use crate::filesystem::Directory;
    use crate::filesystem::identity::named_file::open_regular_with_metadata_error;
    use crate::fixture::Scratch;
    use std::cell::Cell;
    use std::fs;
    use std::time::{Duration, Instant};
    use tokio_util::sync::CancellationToken;

    for late_cancel in [false, true] {
        for metadata_failure in [false, true] {
            let scratch = Scratch::created("project-named-error-stage");
            let parent = Directory::open(&scratch).unwrap();
            if metadata_failure {
                fs::write(scratch.join("config.toml"), b"a").unwrap();
            }
            let cancel = CancellationToken::new();
            let queries = Cell::new(0);
            let stop = if metadata_failure { 2 } else { 1 };
            let hook = || {
                queries.set(queries.get() + 1);
                if late_cancel && queries.get() == stop {
                    cancel.cancel();
                }
            };
            let control = VerificationControl::with_query_hook(
                Instant::now() + Duration::from_secs(10),
                &cancel,
                &hook,
            );
            let error = if metadata_failure {
                open_regular_with_metadata_error(
                    &parent,
                    std::ffi::OsStr::new("config.toml"),
                    control,
                    io::ErrorKind::NotFound.into(),
                )
            } else {
                open_regular_controlled(&parent, std::ffi::OsStr::new("config.toml"), control)
            }
            .unwrap_err();
            assert_eq!(queries.get(), stop);
            let error = named_error(error);
            if metadata_failure {
                assert!(
                    matches!(error, ProjectSourceError::Io(error) if error.kind() == io::ErrorKind::NotFound)
                );
            } else {
                assert!(matches!(error, ProjectSourceError::Changed));
            }
        }
    }
}
