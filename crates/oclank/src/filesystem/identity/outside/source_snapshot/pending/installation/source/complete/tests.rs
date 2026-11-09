use super::*;
use crate::filesystem::identity::outside::private_file::PrivateFile;
use crate::filesystem::identity::outside::source_snapshot::pending::PendingSourceSnapshot;
use crate::filesystem::identity::outside::source_snapshot::tests::parent;
use crate::fixture::Scratch;
use std::cell::Cell;
use std::io::{self, Write as _};
use std::os::unix::fs::{PermissionsExt as _, symlink};

#[test]
fn complete_source_recipe_retains_independent_pending_and_retired_readbacks() {
    for failed_read in [1, 2] {
        for wrong_bytes in [false, true] {
            let fixture = Scratch::created("complete-source-readbacks");
            let Some(parent) = parent(&fixture).unwrap() else {
                assert!(std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_none());
                return;
            };
            let old = PrivateFile::create_new(&parent, OsStr::new("target")).unwrap();
            old.file().write_all(b"old").unwrap();
            let original = SourceSnapshot::open(&parent, OsStr::new("target")).unwrap();
            let pending =
                PendingSourceSnapshot::create_new(&parent, OsStr::new("pending"), b"new".to_vec())
                    .unwrap()
                    .sync_file()
                    .unwrap();
            let guards = Cell::new(0);
            let reads = Cell::new(0);
            let error = pending
                .install_sources_with(
                    original,
                    |_| {
                        guards.set(guards.get() + 1);
                        if wrong_bytes && guards.get() == if failed_read == 1 { 4 } else { 38 } {
                            return Err(ReplacementError::Sources(
                                crate::filesystem::identity::outside::scope::rules_lock::sources::SourcesError::Invalidated,
                            ));
                        }
                        Ok(())
                    },
                    |file| {
                        reads.set(reads.get() + 1);
                        if reads.get() == failed_read {
                            if wrong_bytes {
                                return Ok(b"bad".to_vec());
                            }
                            return Err(io::Error::from_raw_os_error(5).into());
                        }
                        read_body(file)
                    },
                )
                .err()
                .unwrap();
            if wrong_bytes {
                assert!(matches!(
                    error,
                    ReplacementError::Snapshot(SourceSnapshotError::Changed)
                ));
                assert_eq!(guards.get(), if failed_read == 1 { 3 } else { 37 });
            } else {
                assert!(
                    matches!(error, ReplacementError::Snapshot(SourceSnapshotError::Io(ref error)) if error.raw_os_error() == Some(5))
                );
                assert_eq!(guards.get(), if failed_read == 1 { 2 } else { 35 });
            }
            assert_eq!(reads.get(), failed_read);
            let root = parent.outside().canonical_path();
            assert_eq!(root.join("pending").exists(), failed_read == 1);
            assert_eq!(
                std::fs::read(root.join("target")).unwrap(),
                if failed_read == 1 { b"old" } else { b"new" }
            );
        }
    }
}

#[test]
fn complete_source_recipe_retains_original_profile_and_absence_queries() {
    for changed in 0..4 {
        let fixture = Scratch::created("complete-source-original-queries");
        let Some(parent) = parent(&fixture).unwrap() else {
            assert!(std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_none());
            return;
        };
        let old = PrivateFile::create_new(&parent, OsStr::new("target")).unwrap();
        old.file().write_all(b"old").unwrap();
        let original = SourceSnapshot::open(&parent, OsStr::new("target")).unwrap();
        let pending =
            PendingSourceSnapshot::create_new(&parent, OsStr::new("pending"), b"new".to_vec())
                .unwrap()
                .sync_file()
                .unwrap();
        let stopped = match changed {
            0 => 34,
            1 => 36,
            _ => 39,
        };
        let calls = Cell::new(0);
        let error = pending
            .install_for_sources(original, |observation| {
                calls.set(calls.get() + 1);
                if calls.get() == stopped {
                    let InstallationObservation::After {
                        retired: Some((retired, _)),
                        parent,
                        pending_name,
                        ..
                    } = observation
                    else {
                        panic!("retired file was released");
                    };
                    if changed < 2 {
                        retired
                            .file()
                            .set_permissions(std::fs::Permissions::from_mode(0o644))
                            .unwrap();
                    } else {
                        let path = parent.outside().canonical_path().join(pending_name);
                        if changed == 2 {
                            std::fs::write(&path, b"reappeared").unwrap();
                        } else {
                            symlink("missing", path).unwrap();
                        }
                    }
                }
                Ok(())
            })
            .err()
            .unwrap();
        if changed < 2 {
            assert!(matches!(error, ReplacementError::File(_)));
        } else {
            assert!(matches!(
                error,
                ReplacementError::Snapshot(SourceSnapshotError::Changed)
            ));
        }
        assert_eq!(calls.get(), stopped);
        assert_eq!(
            std::fs::read(parent.outside().canonical_path().join("target")).unwrap(),
            b"new"
        );
    }
}
