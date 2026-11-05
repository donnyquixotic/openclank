use super::*;
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::outside::OutsideError;

#[test]
fn trusted_source_snapshot_repeats_complete_present_or_absent_durability_and_native_errors() {
    for present in [false, true] {
        for failed in 0..=2 {
            let fixture = Scratch::created("source-snapshot-durability");
            let Some(parent) = parent(&fixture).unwrap() else {
                return;
            };
            if present {
                payload(&parent, b"original").unwrap();
            }
            let mut selected = SourceSnapshot::open(&parent, OsStr::new("source")).unwrap();
            let files = Cell::new(0);
            let parents = Cell::new(0);
            let result = selected.sync_with(
                |file| {
                    files.set(files.get() + 1);
                    if failed == 1 {
                        invalidate(&fixture, &parent, "mode").unwrap();
                        Err(PrivateFileError::Io(io::Error::from_raw_os_error(13)))
                    } else {
                        file.sync_all()
                    }
                },
                |directory| {
                    parents.set(parents.get() + 1);
                    if failed == 2 {
                        invalidate(&fixture, &parent, "parent").unwrap();
                        Err(PrivateError::Outside(OutsideError::Identity(
                            IdentityError::Io(io::Error::from_raw_os_error(13)),
                        )))
                    } else {
                        directory.sync_ancestors()
                    }
                },
            );
            assert_eq!(files.get(), usize::from(present));
            assert_eq!(parents.get(), usize::from(!(present && failed == 1)));
            if failed == 2 {
                assert!(
                    matches!(result, Err(SourceSnapshotError::Directory(PrivateError::Outside(OutsideError::Identity(IdentityError::Io(error))))) if error.raw_os_error() == Some(13))
                );
            } else if present && failed == 1 {
                assert!(
                    matches!(result, Err(SourceSnapshotError::File(PrivateFileError::Io(error))) if error.raw_os_error() == Some(13))
                );
            } else {
                result.unwrap();
                selected.sync_durable().unwrap();
                selected.sync_durable().unwrap();
            }
        }
    }
}

#[test]
fn trusted_source_snapshot_rechecks_before_between_and_after_successful_syncs() {
    for present in [false, true] {
        for changed in 0..=2 {
            if !present && changed == 1 {
                continue;
            }
            let fixture = Scratch::created("source-snapshot-sync-guards");
            let Some(parent) = parent(&fixture).unwrap() else {
                return;
            };
            if present {
                payload(&parent, b"original").unwrap();
            }
            let mut selected = SourceSnapshot::open(&parent, OsStr::new("source")).unwrap();
            let calls = Cell::new(0);
            let mutate = || {
                if present {
                    fs::write(
                        parent.outside().canonical_path().join("source"),
                        b"mutated!",
                    )
                    .unwrap();
                } else {
                    payload(&parent, b"").unwrap();
                }
            };
            if changed == 0 {
                mutate();
            }
            let result = selected.sync_with(
                |file| {
                    calls.set(calls.get() + 1);
                    file.sync_all()?;
                    if changed == 1 {
                        mutate();
                    }
                    Ok(())
                },
                |directory| {
                    calls.set(calls.get() + 1);
                    directory.sync_ancestors()?;
                    if changed == 2 {
                        mutate();
                    }
                    Ok(())
                },
            );
            assert!(result.is_err(), "{present} {changed}");
            assert_eq!(
                calls.get(),
                if present {
                    changed
                } else {
                    usize::from(changed > 0)
                }
            );
        }
    }
}
