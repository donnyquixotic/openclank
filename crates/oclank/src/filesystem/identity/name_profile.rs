//! Held-directory queries establish name and mount facts without granting repository access.

use std::io;

use super::{IdentityError, native::NativeDirectory};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
/// Observes supported name and mount facts on the original held directory.
pub(crate) fn directory_mount(
    directory: &NativeDirectory,
) -> Result<MountIdentity, NameProfileError> {
    linux::directory_mount(directory)
}

/// Observes the original directory's name and mount facts under the actual operation controls.
#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) fn directory_mount_controlled(
    directory: &NativeDirectory,
    control: super::native::control::VerificationControl<'_>,
) -> Result<MountIdentity, NameProfileError> {
    linux::directory_mount_controlled(directory, control)
}

/// Queries supported current profile facts within an existing original identity frame.
#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) fn directory_mount_within(
    checked: &super::native::graph::CheckedDirectories<'_, '_>,
    directory: &NativeDirectory,
) -> Result<MountIdentity, NameProfileError> {
    linux::directory_mount_within(checked, directory)
}

/// Queries pending held metadata without releasing any directory observation from the walk.
#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) fn directory_mount_pending(
    pending: super::native::selection_walk::mount::PendingProfile<'_>,
) -> Result<MountIdentity, NameProfileError> {
    linux::directory_mount_pending(pending)
}

/// Queries a transient directory's native mount identity under the enclosing frame controls.
#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) fn opened_directory_mount_within(
    checked: &super::native::graph::CheckedDirectories<'_, '_>,
    directory: &crate::filesystem::Directory,
) -> Result<MountIdentity, NameProfileError> {
    linux::opened_directory_mount_within(checked, directory)
}

/// Native mount identity observed on one actual held object.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct MountIdentity {
    pub(crate) id: u64,
    pub(crate) major: u32,
    pub(crate) minor: u32,
}

/// Why an actual directory cannot supply the required native name facts.
#[derive(Debug, thiserror::Error)]
pub(crate) enum NameProfileError {
    #[error("native directory name profile is unsupported")]
    Unsupported,
    #[error("native directory query selected a different object or mount")]
    Changed,
    #[error("native directory query requires a directory")]
    WrongKind,
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Refuses systems without a reviewed native name and mount query profile.
#[cfg(not(target_os = "linux"))]
pub(crate) const fn directory_mount(
    _directory: &NativeDirectory,
) -> Result<MountIdentity, NameProfileError> {
    Err(NameProfileError::Unsupported)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::fixture::Scratch;

    #[test]
    fn directory_name_profile_refuses_unsupported_native_queries() {
        let fixture = Scratch::created("unsupported-name-profile");
        let directory = NativeDirectory::open(fixture.as_ref()).unwrap();
        assert!(matches!(
            directory_mount(&directory),
            Err(NameProfileError::Unsupported)
        ));
    }
}
