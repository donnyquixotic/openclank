use std::cell::Cell;
use std::fs;
use std::io::Seek;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use super::super::tests::parent;
use super::*;
use crate::fixture::Scratch;

fn mutate(
    fixture: &Scratch,
    parent: &PrivateDirectory,
    name: &str,
    change: &str,
) -> io::Result<()> {
    let path = parent.outside().canonical_path().join(name);
    match change {
        "bytes" => fs::write(path, b"changed!"),
        "mode" => fs::set_permissions(path, fs::Permissions::from_mode(0o644)),
        "links" => fs::hard_link(path, fixture.join("alias")),
        "object" => {
            fs::rename(&path, path.with_extension("old"))?;
            fs::copy(path.with_extension("old"), path)?;
            Ok(())
        }
        "parent" => fs::set_permissions(
            parent.outside().canonical_path(),
            fs::Permissions::from_mode(0o755),
        ),
        "data-alias" => {
            fs::remove_file(fixture.join("data-alias"))?;
            fs::create_dir(fixture.join("data-alias"))
        }
        _ => Err(io::Error::other("unknown fixture change")),
    }
}

fn native_failure(error: ProtectedSnapshotError) -> bool {
    matches!(error,ProtectedSnapshotError::File(PrivateFileError::Io(error)) if error.raw_os_error()==Some(5))
}

#[test]
fn pending_binding_snapshot_bounds_original_bytes_before_creation_and_retains_the_installed_object()
{
    let fixture = Scratch::created("pending-snapshot-bounds");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    let called = Cell::new(false);
    let result = PendingSnapshot::create_with(
        &parent,
        OsStr::new("oversized"),
        vec![0; MAX_REPOSITORY_BINDING_BYTES + 1],
        |_, _| {
            called.set(true);
            Ok(())
        },
    );
    assert!(matches!(
        result,
        Err(ProtectedSnapshotError::Read(BindingFileError::TooLarge))
    ));
    assert!(!called.get());
    assert!(!parent.outside().canonical_path().join("oversized").exists());
    for (index, length) in [0, MAX_REPOSITORY_BINDING_BYTES].into_iter().enumerate() {
        let old = format!("pending-{index}");
        let new = format!("final-{index}");
        let bytes = vec![0xff; length];
        let pending =
            PendingSnapshot::create_new(&parent, OsStr::new(&old), bytes.clone()).unwrap();
        let original = fs::metadata(parent.outside().canonical_path().join(&old))
            .unwrap()
            .ino();
        let synced = pending.sync_file().unwrap();
        let mut installed = synced.install_new(OsStr::new(&new)).unwrap();
        assert_eq!(installed.bytes(), bytes);
        assert_eq!(installed.file.file().metadata().unwrap().ino(), original);
        assert_eq!(
            installed.file.file().stream_position().unwrap(),
            length as u64
        );
        installed.sync_durable().unwrap();
        installed.sync_durable().unwrap();
        assert!(!parent.outside().canonical_path().join(old).exists());
        assert_eq!(
            fs::read(parent.outside().canonical_path().join(new)).unwrap(),
            bytes
        );
    }
}

#[test]
fn pending_binding_snapshot_checks_write_guards_readback_and_native_failure_precedence() {
    for change in ["bytes", "mode", "links", "object", "parent", "data-alias"] {
        let fixture = Scratch::created("pending-snapshot-write-guard");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let file = PendingFile::create_new(&parent, OsStr::new("binding")).unwrap();
        mutate(&fixture, &parent, "binding", change).unwrap();
        let called = Cell::new(false);
        let result = PendingSnapshot::write_with(file, b"original".to_vec(), |_, _| {
            called.set(true);
            Ok(())
        });
        if change == "bytes" {
            assert!(result.is_err());
            assert!(called.get());
        } else {
            assert!(result.is_err());
            assert!(!called.get(), "{change}");
        }
    }
    for fail in [false, true] {
        let fixture = Scratch::created("pending-snapshot-write-failure");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let result = PendingSnapshot::create_with(
            &parent,
            OsStr::new("binding"),
            b"original".to_vec(),
            |file, bytes| {
                write_body(file, &bytes[..3])?;
                mutate(&fixture, &parent, "binding", "mode")?;
                if fail {
                    Err(io::Error::from_raw_os_error(5))
                } else {
                    Ok(())
                }
            },
        );
        if fail {
            assert!(native_failure(result.err().unwrap()));
        } else {
            assert!(result.is_err());
        }
        assert_eq!(
            fs::read(parent.outside().canonical_path().join("binding")).unwrap(),
            b"ori"
        );
    }
    let fixture = Scratch::created("pending-snapshot-short-write");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    assert!(matches!(
        PendingSnapshot::create_with(
            &parent,
            OsStr::new("binding"),
            b"original".to_vec(),
            |_, _| Ok(())
        ),
        Err(ProtectedSnapshotError::Changed)
    ));
}

#[test]
fn pending_binding_snapshot_rechecks_sync_before_exposing_the_synced_state() {
    for change in ["bytes", "mode", "links", "object", "parent", "data-alias"] {
        for point in ["before", "during"] {
            for fail in [false, true] {
                let fixture = Scratch::created("pending-snapshot-sync");
                let Some(parent) = parent(&fixture).unwrap() else {
                    return;
                };
                let pending = PendingSnapshot::create_new(
                    &parent,
                    OsStr::new("binding"),
                    b"original".to_vec(),
                )
                .unwrap();
                if point == "before" {
                    mutate(&fixture, &parent, "binding", change).unwrap();
                }
                let called = Cell::new(false);
                let result = pending.sync_with(|file| {
                    called.set(true);
                    file.sync_all()?;
                    mutate(&fixture, &parent, "binding", change)?;
                    if fail {
                        Err(PrivateFileError::Io(io::Error::from_raw_os_error(5)))
                    } else {
                        Ok(())
                    }
                });
                if point == "before" {
                    assert!(!called.get());
                    assert!(result.is_err());
                } else if fail {
                    assert!(called.get());
                    assert!(native_failure(result.err().unwrap()));
                } else {
                    assert!(called.get());
                    assert!(result.is_err(), "{change}");
                }
            }
        }
    }
}

#[test]
fn pending_binding_snapshot_rechecks_original_bytes_and_protection_before_installation() {
    for change in ["bytes", "mode", "links", "object", "parent", "data-alias"] {
        let fixture = Scratch::created("pending-snapshot-install-precheck");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let synced =
            PendingSnapshot::create_new(&parent, OsStr::new("binding"), b"original".to_vec())
                .unwrap()
                .sync_file()
                .unwrap();
        mutate(&fixture, &parent, "binding", change).unwrap();
        let called = Cell::new(false);
        assert!(
            synced
                .install_with(OsStr::new("final"), |_, _| {
                    called.set(true);
                    unreachable!()
                })
                .is_err()
        );
        assert!(!called.get());
        assert!(!parent.outside().canonical_path().join("final").exists());
    }
}

#[test]
fn pending_binding_snapshot_keeps_the_same_original_bytes_and_object_after_installation() {
    for change in ["bytes", "mode", "links", "object", "parent", "data-alias"] {
        for fail in [false, true] {
            let fixture = Scratch::created("pending-snapshot-install-postcheck");
            let Some(parent) = parent(&fixture).unwrap() else {
                return;
            };
            let synced =
                PendingSnapshot::create_new(&parent, OsStr::new("binding"), b"original".to_vec())
                    .unwrap()
                    .sync_file()
                    .unwrap();
            let result = synced.install_with(OsStr::new("final"), |file, name| {
                let installed = file.install_new(name)?;
                mutate(&fixture, &parent, "final", change)?;
                if fail {
                    Err(PrivateFileError::Io(io::Error::from_raw_os_error(5)))
                } else {
                    Ok(installed)
                }
            });
            if fail {
                assert!(native_failure(result.err().unwrap()));
            } else {
                assert!(result.is_err(), "{change}");
            }
            assert!(parent.outside().canonical_path().join("final").exists());
        }
    }
}

#[test]
fn pending_binding_snapshot_never_adopts_or_replaces_an_existing_final_candidate() {
    let fixture = Scratch::created("pending-snapshot-existing");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    let synced = PendingSnapshot::create_new(&parent, OsStr::new("binding"), b"original".to_vec())
        .unwrap()
        .sync_file()
        .unwrap();
    let existing = PrivateFile::create_new(&parent, OsStr::new("final")).unwrap();
    write_body(&existing, b"original").unwrap();
    let original = existing.file().metadata().unwrap().ino();
    assert!(
        matches!(synced.install_new(OsStr::new("final")),Err(ProtectedSnapshotError::File(PrivateFileError::Io(error))) if error.kind()==io::ErrorKind::AlreadyExists)
    );
    assert_eq!(
        fs::metadata(parent.outside().canonical_path().join("final"))
            .unwrap()
            .ino(),
        original
    );
    assert_eq!(
        fs::read(parent.outside().canonical_path().join("binding")).unwrap(),
        b"original"
    );
}

#[test]
fn pending_binding_snapshot_rejects_oversized_bytes_before_writing_a_separately_created_file() {
    let fixture = Scratch::created("pending-binding-write-bound");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    let file = PendingFile::create_new(&parent, OsStr::new("pending")).unwrap();
    assert!(matches!(
        PendingSnapshot::write_new(file, vec![b' '; MAX_REPOSITORY_BINDING_BYTES + 1]),
        Err(ProtectedSnapshotError::Read(BindingFileError::TooLarge))
    ));
    assert_eq!(
        fs::metadata(parent.outside().canonical_path().join("pending"))
            .unwrap()
            .len(),
        0
    );
}
