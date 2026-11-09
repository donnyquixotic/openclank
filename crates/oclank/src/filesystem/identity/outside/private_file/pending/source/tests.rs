use super::*;
use crate::filesystem::identity::outside::private_file::tests::{namespace, outside_base};
use crate::filesystem::identity::outside::scope::rules_lock::sources::SourcesError;
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};

#[test]
fn source_native_installation_preserves_every_frame_and_truthful_guard_failure_prefix() {
    for present in [false, true] {
        let total = if present { 19 } else { 4 };
        let before = if present { 6 } else { 2 };
        for stopped in 0..=total {
            let fixture = Scratch::created("source-native-frames");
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
            let inode = pending.checked().file().metadata().unwrap().ino();
            let calls = Cell::new(0);
            let mut guard = |files: InstallationFiles<'_>| {
                calls.set(calls.get() + 1);
                match files {
                    InstallationFiles::Before { pending, original } => {
                        assert!(calls.get() <= before);
                        assert_eq!(pending.file().metadata().unwrap().ino(), inode);
                        assert_eq!(original.is_some(), present);
                    }
                    InstallationFiles::After { installed, retired } => {
                        assert!(calls.get() > before);
                        assert_eq!(installed.file().metadata().unwrap().ino(), inode);
                        assert_eq!(retired.is_some(), present);
                        if let Some(file) = retired {
                            assert_eq!(file.file().metadata().unwrap().nlink(), 0);
                        }
                    }
                }
                if calls.get() == stopped {
                    return Err(ReplacementError::Sources(SourcesError::Invalidated));
                }
                Ok(())
            };
            let result = if let Some(original) = original {
                pending
                    .replace_for_sources(original, &mut guard)
                    .and_then(|replaced| replaced.into_parts_for_sources(&mut guard).map(|_| ()))
            } else {
                pending
                    .install_new_for_sources(OsStr::new("target"), &mut guard)
                    .map(|_| ())
            };
            if stopped == 0 {
                assert!(result.is_ok());
                assert_eq!(calls.get(), total);
            } else {
                assert!(matches!(
                    result,
                    Err(ReplacementError::Sources(SourcesError::Invalidated))
                ));
                assert_eq!(calls.get(), stopped);
            }
            let renamed = stopped == 0 || stopped > before;
            let root = parent.outside().canonical_path();
            assert_eq!(root.join("pending").exists(), !renamed);
            assert_eq!(root.join("target").exists(), renamed || present);
            if root.join("target").exists() {
                assert_eq!(
                    fs::read(root.join("target")).unwrap(),
                    if renamed { b"new" } else { b"old" }
                );
            }
        }
    }
}

#[test]
fn source_native_installation_keeps_location_object_retired_and_absence_assertions() {
    for changed in 0..5 {
        let fixture = Scratch::created("source-native-assertions");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            assert!(std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_none());
            return;
        };
        let pending = PendingFile::create_new(&parent, OsStr::new("pending")).unwrap();
        assert!(matches!(
            pending
                .checked()
                .require_location_fact(&parent, OsStr::new("wrong")),
            Err(PrivateFileError::Changed)
        ));
        let original = match changed {
            0 => PrivateFile::create_new(&namespace(&base).unwrap().unwrap(), OsStr::new("target"))
                .unwrap(),
            1 => PrivateFile::open(&parent, OsStr::new("pending")).unwrap(),
            _ => PrivateFile::create_new(&parent, OsStr::new("target")).unwrap(),
        };
        let calls = Cell::new(0);
        let error = pending
            .replace_for_sources(original, |files: InstallationFiles<'_>| {
                calls.set(calls.get() + 1);
                if let InstallationFiles::After {
                    retired: Some(retired),
                    ..
                } = files
                {
                    if changed == 2 && calls.get() == 9 {
                        retired
                            .file()
                            .set_permissions(fs::Permissions::from_mode(0o644))
                            .unwrap();
                    }
                    if calls.get() == 11 {
                        let pending_path = parent.outside().canonical_path().join("pending");
                        if changed == 3 {
                            fs::write(&pending_path, b"reappeared").unwrap();
                        }
                        if changed == 4 {
                            symlink("missing", &pending_path).unwrap();
                        }
                    }
                }
                Ok(())
            })
            .err()
            .unwrap();
        assert!(matches!(error, ReplacementError::File(_)));
        assert_eq!(
            calls.get(),
            match changed {
                0 => 3,
                1 => 4,
                2 => 9,
                _ => 11,
            }
        );
    }
}

#[test]
fn source_native_installation_keeps_rename_errno_without_a_post_callback() {
    for present in [false, true] {
        for raced in [false, true] {
            if present && raced {
                continue;
            }
            let fixture = Scratch::created("source-native-errno");
            let base = outside_base(&fixture).unwrap();
            let Some(parent) = namespace(&base).unwrap() else {
                assert!(std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_none());
                return;
            };
            let pending = PendingFile::create_new(&parent, OsStr::new("pending")).unwrap();
            let original =
                present.then(|| PrivateFile::create_new(&parent, OsStr::new("target")).unwrap());
            let calls = Cell::new(0);
            let before = if present { 6 } else { 2 };
            let guard = |files: InstallationFiles<'_>| {
                assert!(matches!(files, InstallationFiles::Before { .. }));
                calls.set(calls.get() + 1);
                if calls.get() == before {
                    let root = parent.outside().canonical_path();
                    if raced {
                        fs::write(root.join("target"), b"raced").unwrap();
                    } else {
                        fs::remove_file(root.join("pending")).unwrap();
                    }
                }
                Ok(())
            };
            let result = if let Some(original) = original {
                pending.replace_for_sources(original, guard).map(|_| ())
            } else {
                pending
                    .install_new_for_sources(OsStr::new("target"), guard)
                    .map(|_| ())
            };
            assert!(
                matches!(result, Err(ReplacementError::File(PrivateFileError::Io(ref error)))
                if error.raw_os_error() == Some(if raced { 17 } else { 2 }))
            );
            assert_eq!(calls.get(), before);
        }
    }
}
