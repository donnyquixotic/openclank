use super::*;
use crate::filesystem::identity::outside::source_snapshot::pending::PendingSourceSnapshot;
use crate::filesystem::identity::outside::source_snapshot::tests::parent;
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::io::Write as _;

#[test]
fn source_installation_original_readbacks_remain_required_when_owner_guards_succeed() {
    for stopped in [1, 3, 7, 9, 11] {
        let fixture = Scratch::created("source-installation-readbacks");
        let Some(parent) = parent(&fixture).unwrap() else {
            assert!(std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_none());
            return;
        };
        let original = PrivateFile::create_new(&parent, OsStr::new("target")).unwrap();
        original.file().write_all(b"old").unwrap();
        let old_writer = original;
        let target_path = parent.outside().canonical_path().join("target");
        let pending_path = parent.outside().canonical_path().join("pending");
        let original = SourceSnapshot::open(&parent, OsStr::new("target")).unwrap();
        let pending =
            PendingSourceSnapshot::create_new(&parent, OsStr::new("pending"), b"new".to_vec())
                .unwrap()
                .sync_file()
                .unwrap();
        let calls = Cell::new(0);
        let error = pending
            .install_guarded::<SourceSnapshotError>(original, |_| {
                calls.set(calls.get() + 1);
                if calls.get() == stopped {
                    if stopped == 1 {
                        fs::write(&pending_path, b"bad").unwrap();
                    } else if stopped == 9 {
                        old_writer.file().write_all(b"bad").unwrap();
                    } else {
                        fs::write(&target_path, b"bad").unwrap();
                    }
                }
                Ok(())
            })
            .err()
            .unwrap();
        assert!(matches!(error, SourceSnapshotError::Changed));
        assert_eq!(calls.get(), stopped);
    }
}

#[derive(Debug)]
enum RecipeFailure {
    Local(SourceSnapshotError),
    Guard(usize),
}
impl From<SourceSnapshotError> for RecipeFailure {
    fn from(error: SourceSnapshotError) -> Self {
        Self::Local(error)
    }
}
impl From<super::super::PrivateFileError> for RecipeFailure {
    fn from(error: super::super::PrivateFileError) -> Self {
        Self::Local(error.into())
    }
}

#[test]
fn guarded_snapshot_recipe_exposes_every_original_fact_and_preserves_callback_failures() {
    for present in [false, true] {
        for stopped in [
            0,
            1,
            if present { 6 } else { 4 },
            if present { 12 } else { 8 },
        ] {
            let fixture = Scratch::created("snapshot-installation-callbacks");
            let Some(parent) = parent(&fixture).unwrap() else {
                assert!(std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_none());
                return;
            };
            if present {
                let file = PrivateFile::create_new(&parent, OsStr::new("target")).unwrap();
                file.file().write_all(b"old").unwrap();
            }
            let original = SourceSnapshot::open(&parent, OsStr::new("target")).unwrap();
            let pending =
                PendingSourceSnapshot::create_new(&parent, OsStr::new("pending"), b"new".to_vec())
                    .unwrap()
                    .sync_file()
                    .unwrap();
            let calls = Cell::new(0);
            let result = pending.install_guarded(
                original,
                |observation: InstallationObservation<'_>| -> Result<(), RecipeFailure> {
                    calls.set(calls.get() + 1);
                    match observation {
                        InstallationObservation::Before { original, pending } => {
                            assert_eq!(original.original_file().is_some(), present);
                            assert!(std::ptr::eq(original.original_parent(), parent.as_ref()));
                            let PendingVerification::Materialized { file, bytes } = pending else {
                                panic!("synced pending became unmaterialized")
                            };
                            assert_eq!(file.name(), OsStr::new("pending"));
                            assert_eq!(bytes, b"new");
                        }
                        InstallationObservation::After {
                            installed,
                            bytes,
                            retired,
                            parent: actual,
                            pending_name,
                        } => {
                            assert_eq!(installed.name(), OsStr::new("target"));
                            assert_eq!(bytes, b"new");
                            assert!(std::ptr::eq(actual, parent.as_ref()));
                            assert_eq!(pending_name, OsStr::new("pending"));
                            assert_eq!(retired.is_some(), present);
                            if let Some((file, bytes)) = retired {
                                assert_eq!(file.file().metadata().unwrap().len(), 3);
                                assert_eq!(bytes, b"old");
                            }
                        }
                    }
                    if calls.get() == stopped {
                        return Err(RecipeFailure::Guard(stopped));
                    }
                    Ok(())
                },
            );
            match result {
                Ok(snapshot) => {
                    assert_eq!(stopped, 0);
                    assert_eq!(snapshot.bytes(), Some(b"new".as_slice()));
                    assert_eq!(calls.get(), if present { 12 } else { 8 });
                }
                Err(RecipeFailure::Guard(actual)) => {
                    assert_eq!(actual, stopped);
                    assert_eq!(calls.get(), stopped);
                }
                Err(RecipeFailure::Local(error)) => panic!("unexpected local error: {error:?}"),
            }
            let renamed = stopped != 1;
            assert_eq!(
                parent.outside().canonical_path().join("pending").exists(),
                !renamed
            );
            let target = parent.outside().canonical_path().join("target");
            assert_eq!(target.exists(), renamed || present);
            if target.exists() {
                assert_eq!(
                    fs::read(target).unwrap(),
                    if renamed { b"new" } else { b"old" }
                );
            }
        }
    }
}
