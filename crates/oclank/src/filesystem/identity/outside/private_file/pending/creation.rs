//! Source pending creation retains complete original-owner guards without reading future bytes.

use super::{
    PendingFile, PrivateDirectory, PrivateError, PrivateFile, PrivateFileError, require_child_name,
    require_outside,
};
use crate::filesystem::identity::outside::private_file::create_private;
use crate::filesystem::identity::outside::scope::rules_lock::sources::frame::PendingVerification;
use crate::filesystem::identity::outside::scope::rules_lock::sources::replacement::ReplacementError;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::sync::Arc;

impl PendingFile {
    /// Exclusively creates one original object with source-owned parent and unmaterialized cuts.
    pub(in crate::filesystem::identity::outside) fn create_for_sources(
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
        guard: impl FnMut(
            &PrivateDirectory,
            Option<PendingVerification<'_>>,
        ) -> Result<(), ReplacementError>,
    ) -> Result<Self, ReplacementError> {
        Self::create_sources_with(parent, name, guard, |directory, name| {
            create_private(directory.outside().native.directory(), name)
        })
    }

    fn create_sources_with(
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
        mut guard: impl FnMut(
            &PrivateDirectory,
            Option<PendingVerification<'_>>,
        ) -> Result<(), ReplacementError>,
        create: impl FnOnce(&PrivateDirectory, &OsStr) -> Result<File, PrivateFileError>,
    ) -> Result<Self, ReplacementError> {
        require_child_name(name).map_err(PrivateFileError::from)?;
        guard(parent, None)?;
        let outside = parent.outside();
        require_outside(
            &outside.canonical_path().join(name),
            &outside.repository,
            &outside.worktree,
        )
        .map_err(PrivateError::from)
        .map_err(PrivateFileError::from)?;
        guard(parent, None)?;
        let file = match create(parent, name) {
            Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(ReplacementError::PendingCollision);
            }
            result => result?,
        };
        let selected = PrivateFile {
            file,
            parent: Arc::clone(parent),
            name: name.to_owned(),
        };
        guard(parent, Some(PendingVerification::Unmaterialized(&selected)))?;
        guard(parent, Some(PendingVerification::Unmaterialized(&selected)))?;
        Ok(Self(selected))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::identity::outside::private_file::tests::{namespace, outside_base};
    use crate::fixture::Scratch;
    use std::cell::Cell;

    #[test]
    fn source_pending_creation_native_errors_stop_before_postguards_and_keep_their_cause() {
        let fixture = Scratch::created("source-pending-native-failure");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            assert!(std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_none());
            return;
        };
        for errno in [2, 5, 17] {
            let calls = Cell::new(0);
            let result = PendingFile::create_sources_with(
                &parent,
                OsStr::new(".pending-native"),
                |_, _| {
                    calls.set(calls.get() + 1);
                    assert!(calls.get() <= 2, "native error reached a postguard");
                    Ok(())
                },
                |_, _| Err(PrivateFileError::Io(io::Error::from_raw_os_error(errno))),
            );
            match result.err().unwrap() {
                ReplacementError::File(PrivateFileError::Io(error)) => {
                    assert_eq!(error.raw_os_error(), Some(errno));
                }
                ReplacementError::PendingCollision => assert_eq!(errno, 17),
                error => panic!("native cause changed: {error:?}"),
            }
            assert_eq!(calls.get(), 2);
        }
    }
}
