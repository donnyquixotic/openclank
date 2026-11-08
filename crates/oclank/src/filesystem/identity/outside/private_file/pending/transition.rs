//! Rename callbacks borrow the actual original descriptors before and after native conversion.

use super::super::PrivateFile;
use super::replacement::RetiredFile;

/// Descriptor facts for one call; no verification result or mutable transition state is retained.
pub(in crate::filesystem::identity::outside) enum InstallationFiles<'files> {
    Before {
        pending: &'files PrivateFile,
        original: Option<&'files PrivateFile>,
    },
    After {
        installed: &'files PrivateFile,
        retired: Option<&'files RetiredFile>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::identity::outside::private_file::pending::PendingFile;
    use crate::filesystem::identity::outside::private_file::{
        PrivateFileError,
        tests::{namespace, outside_base},
    };
    use crate::fixture::Scratch;
    use std::cell::Cell;
    use std::ffi::OsStr;
    use std::fs;
    use std::io::Write as _;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    #[derive(Debug)]
    enum Failure {
        Native(PrivateFileError),
        Guard,
    }
    impl From<PrivateFileError> for Failure {
        fn from(error: PrivateFileError) -> Self {
            Self::Native(error)
        }
    }

    #[test]
    fn installation_callbacks_borrow_exact_original_descriptors_on_both_sides_of_native_rename() {
        for present in [false, true] {
            let fixture = Scratch::created("installation-callback-originals");
            let base = outside_base(&fixture).unwrap();
            let Some(parent) = namespace(&base).unwrap() else {
                assert!(std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_none());
                return;
            };
            let pending = PendingFile::create_new(&parent, OsStr::new("pending")).unwrap();
            pending.checked().file().write_all(b"new").unwrap();
            let original =
                present.then(|| PrivateFile::create_new(&parent, OsStr::new("target")).unwrap());
            if let Some(file) = &original {
                file.file().write_all(b"old").unwrap();
            }
            let new_inode = pending.checked().file().metadata().unwrap().ino();
            let old_inode = original
                .as_ref()
                .map(|file| file.file().metadata().unwrap().ino());
            let calls = Cell::new(0);
            let guard = |files: InstallationFiles<'_>| -> Result<(), Failure> {
                calls.set(calls.get() + 1);
                match files {
                    InstallationFiles::Before { pending, original } => {
                        assert_eq!(calls.get(), 1);
                        assert_eq!(pending.file().metadata().unwrap().ino(), new_inode);
                        assert_eq!(
                            original.map(|file| file.file().metadata().unwrap().ino()),
                            old_inode
                        );
                    }
                    InstallationFiles::After { installed, retired } => {
                        assert_eq!(calls.get(), 2);
                        assert_eq!(installed.name(), OsStr::new("target"));
                        assert_eq!(installed.file().metadata().unwrap().ino(), new_inode);
                        assert_eq!(
                            retired.map(|file| file.file().metadata().unwrap().ino()),
                            old_inode
                        );
                        if let Some(retired) = retired {
                            assert_eq!(retired.file().metadata().unwrap().nlink(), 0);
                        }
                        assert!(!parent.outside().canonical_path().join("pending").exists());
                    }
                }
                Ok(())
            };
            if let Some(original) = original {
                pending
                    .replace_guarded(original, guard)
                    .unwrap()
                    .recheck()
                    .unwrap();
            } else {
                pending
                    .install_new_guarded(OsStr::new("target"), guard)
                    .unwrap()
                    .recheck()
                    .unwrap();
            }
            assert_eq!(calls.get(), 2);
        }
    }

    #[test]
    fn installation_callbacks_preserve_native_errors_and_truthful_pre_and_post_failure_prefixes() {
        for present in [false, true] {
            for failed in 0..=3 {
                if !present && failed == 3 {
                    continue;
                }
                let fixture = Scratch::created("installation-callback-failure");
                let base = outside_base(&fixture).unwrap();
                let Some(parent) = namespace(&base).unwrap() else {
                    assert!(
                        std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_none()
                    );
                    return;
                };
                let pending = PendingFile::create_new(&parent, OsStr::new("pending")).unwrap();
                pending.checked().file().write_all(b"new").unwrap();
                let original = present
                    .then(|| PrivateFile::create_new(&parent, OsStr::new("target")).unwrap());
                if let Some(file) = &original {
                    file.file().write_all(b"old").unwrap();
                }
                let pending_path = parent.outside().canonical_path().join("pending");
                let target_path = parent.outside().canonical_path().join("target");
                let calls = Cell::new(0);
                let guard = |files: InstallationFiles<'_>| -> Result<(), Failure> {
                    calls.set(calls.get() + 1);
                    match files {
                        InstallationFiles::Before { .. } if failed == 0 => Err(Failure::Guard),
                        InstallationFiles::Before { .. } if failed == 2 => {
                            fs::remove_file(&pending_path).unwrap();
                            Ok(())
                        }
                        InstallationFiles::Before {
                            original: Some(original),
                            ..
                        } if failed == 3 => {
                            original
                                .file()
                                .set_permissions(fs::Permissions::from_mode(0o644))
                                .unwrap();
                            Ok(())
                        }
                        InstallationFiles::After { .. } => Err(Failure::Guard),
                        InstallationFiles::Before { .. } => Ok(()),
                    }
                };
                let error = if let Some(original) = original {
                    pending.replace_guarded(original, guard).err().unwrap()
                } else {
                    pending
                        .install_new_guarded(OsStr::new("target"), guard)
                        .err()
                        .unwrap()
                };
                match error {
                    Failure::Native(PrivateFileError::Io(error)) => {
                        assert_eq!(failed, 2);
                        assert_eq!(error.raw_os_error(), Some(2));
                    }
                    Failure::Guard => assert_ne!(failed, 2),
                    error @ Failure::Native(_) => {
                        panic!("native transition cause changed: {error:?}")
                    }
                }
                assert_eq!(calls.get(), if matches!(failed, 1 | 3) { 2 } else { 1 });
                assert_failure_prefix(present, failed, &pending_path, &target_path);
            }
        }
    }
    fn assert_failure_prefix(
        present: bool,
        failed: usize,
        pending_path: &std::path::Path,
        target_path: &std::path::Path,
    ) {
        if matches!(failed, 1 | 3) {
            assert_eq!(fs::read(target_path).unwrap(), b"new");
            assert!(!pending_path.exists());
        } else {
            assert_eq!(target_path.exists(), present);
            if present {
                assert_eq!(fs::read(target_path).unwrap(), b"old");
            }
        }
    }
}
