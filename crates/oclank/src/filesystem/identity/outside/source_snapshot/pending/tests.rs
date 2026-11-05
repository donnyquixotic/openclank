use std::cell::Cell;
use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

use super::*;
use crate::filesystem::identity::outside::source_snapshot::tests::parent;
use crate::fixture::Scratch;

const PENDING: &str = ".pending-00000000000000000000000000000001";
const FINAL: &str = "repository.toml";

#[test]
fn pending_source_snapshot_bounds_before_creation_or_writes_and_preserves_exact_raw_bytes() {
    for length in [0, 1_048_576, 1_048_577] {
        let fixture = Scratch::created("pending-source-bound");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let bytes = vec![0xff; length];
        let called = Cell::new(false);
        let result = PendingSourceSnapshot::create_with(
            &parent,
            OsStr::new(PENDING),
            bytes.clone(),
            |file, bytes| {
                called.set(true);
                write_body(file, bytes)
            },
        );
        if length > MAX_SOURCE_BYTES {
            assert!(matches!(result, Err(SourceSnapshotError::TooLarge)));
            assert!(!called.get());
            assert!(!parent.outside().canonical_path().join(PENDING).exists());
            let file = PendingFile::create_new(&parent, OsStr::new(PENDING)).unwrap();
            assert!(matches!(
                PendingSourceSnapshot::write_new(file, bytes),
                Err(SourceSnapshotError::TooLarge)
            ));
            assert_eq!(
                fs::metadata(parent.outside().canonical_path().join(PENDING))
                    .unwrap()
                    .len(),
                0
            );
        } else {
            assert!(called.get());
            let mut selected = result.unwrap();
            selected.recheck().unwrap();
            let synced = selected.sync_file().unwrap();
            let mut installed = synced.install_new(OsStr::new(FINAL)).unwrap();
            assert_eq!(installed.bytes(), Some(bytes.as_slice()));
            installed.sync_durable().unwrap();
        }
    }
}

#[test]
fn pending_source_snapshot_public_path_keeps_the_original_descriptor_inode_and_complete_bytes() {
    let fixture = Scratch::created("pending-source-object");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    let selected =
        PendingSourceSnapshot::create_new(&parent, OsStr::new(PENDING), b"version = 1\n".to_vec())
            .unwrap();
    let descriptor = selected.file.checked().file().as_raw_fd();
    let inode = selected.file.checked().file().metadata().unwrap().ino();
    let synced = selected.sync_file().unwrap();
    let mut installed = synced.install_new(OsStr::new(FINAL)).unwrap();
    let Observation::Present { file, .. } = &installed.0 else {
        panic!("expected present source");
    };
    assert_eq!(file.file().as_raw_fd(), descriptor);
    assert_eq!(file.file().metadata().unwrap().ino(), inode);
    assert_eq!(installed.bytes(), Some(b"version = 1\n".as_slice()));
    assert!(!parent.outside().canonical_path().join(PENDING).exists());
    installed.recheck().unwrap();
    installed.sync_durable().unwrap();
}

#[test]
fn pending_source_snapshot_collisions_never_adopt_or_rewrite_existing_names() {
    let fixture = Scratch::created("pending-source-collision");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    PendingSourceSnapshot::create_new(&parent, OsStr::new(PENDING), b"existing".to_vec()).unwrap();
    assert!(
        matches!(PendingSourceSnapshot::create_new(&parent, OsStr::new(PENDING), b"replacement".to_vec()), Err(SourceSnapshotError::File(PrivateFileError::Io(error))) if error.kind() == io::ErrorKind::AlreadyExists)
    );
    assert_eq!(
        fs::read(parent.outside().canonical_path().join(PENDING)).unwrap(),
        b"existing"
    );
    let pending =
        PendingSourceSnapshot::create_new(&parent, OsStr::new("other-pending"), b"new".to_vec())
            .unwrap()
            .sync_file()
            .unwrap();
    let destination = parent.outside().canonical_path().join(FINAL);
    fs::write(&destination, b"racer").unwrap();
    fs::set_permissions(&destination, fs::Permissions::from_mode(0o600)).unwrap();
    let inode = fs::metadata(&destination).unwrap().ino();
    assert!(
        matches!(pending.install_new(OsStr::new(FINAL)), Err(SourceSnapshotError::File(PrivateFileError::Io(error))) if error.kind() == io::ErrorKind::AlreadyExists)
    );
    assert_eq!(fs::read(&destination).unwrap(), b"racer");
    assert_eq!(fs::metadata(destination).unwrap().ino(), inode);
}

#[test]
fn pending_source_snapshot_guards_writes_and_refuses_partial_or_mismatched_readback() {
    for failure in ["before", "after", "partial", "mismatch", "links"] {
        let fixture = Scratch::created("pending-source-write");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let path = parent.outside().canonical_path().join(PENDING);
        let file = PendingFile::create_new(&parent, OsStr::new(PENDING)).unwrap();
        if failure == "before" {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let called = Cell::new(false);
        let result =
            PendingSourceSnapshot::write_with(file, b"original".to_vec(), |file, bytes| {
                called.set(true);
                match failure {
                    "partial" => {
                        write_body(file, &bytes[..2])?;
                        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
                        Err(io::Error::from_raw_os_error(13))
                    }
                    "mismatch" => write_body(file, b"different"),
                    "links" => {
                        write_body(file, bytes)?;
                        fs::hard_link(&path, fixture.join("alias"))
                    }
                    _ => {
                        write_body(file, bytes)?;
                        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))
                    }
                }
            });
        if failure == "partial" {
            assert!(
                matches!(result, Err(SourceSnapshotError::Io(error)) if error.raw_os_error() == Some(13))
            );
        } else {
            assert!(result.is_err(), "{failure}");
        }
        assert_eq!(called.get(), failure != "before");
        assert!(!parent.outside().canonical_path().join(FINAL).exists());
    }
}

#[test]
fn pending_source_snapshot_checks_original_bytes_and_protection_around_sync_with_native_priority() {
    for failure in [
        "before-bytes",
        "before-mode",
        "after-bytes",
        "after-mode",
        "native",
    ] {
        let fixture = Scratch::created("pending-source-sync");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let selected =
            PendingSourceSnapshot::create_new(&parent, OsStr::new(PENDING), b"original".to_vec())
                .unwrap();
        let path = parent.outside().canonical_path().join(PENDING);
        match failure {
            "before-bytes" => fs::write(&path, b"modified").unwrap(),
            "before-mode" => fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap(),
            _ => {}
        }
        let called = Cell::new(false);
        let result = selected.sync_with(|file| {
            called.set(true);
            match failure {
                "after-bytes" => {
                    file.sync_all()?;
                    fs::write(&path, b"modified")?;
                    Ok(())
                }
                "after-mode" => {
                    file.sync_all()?;
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
                    Ok(())
                }
                _ => {
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
                    Err(PrivateFileError::Io(io::Error::from_raw_os_error(13)))
                }
            }
        });
        if failure == "native" {
            assert!(
                matches!(result, Err(SourceSnapshotError::File(PrivateFileError::Io(error))) if error.raw_os_error() == Some(13))
            );
        } else {
            assert!(result.is_err(), "{failure}");
        }
        assert_eq!(called.get(), !failure.starts_with("before"));
    }
    let fixture = Scratch::created("pending-source-public-sync");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    let selected =
        PendingSourceSnapshot::create_new(&parent, OsStr::new(PENDING), b"original".to_vec())
            .unwrap();
    fs::write(parent.outside().canonical_path().join(PENDING), b"modified").unwrap();
    assert!(matches!(
        selected.sync_file(),
        Err(SourceSnapshotError::Changed)
    ));
}

#[test]
fn pending_source_snapshot_install_requires_the_original_synced_bytes_name_and_namespace() {
    for failure in [
        "before-bytes",
        "before-mode",
        "wrong-name",
        "wrong-parent",
        "after-bytes",
        "after-object",
        "native",
    ] {
        let fixture = Scratch::created("pending-source-install");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let synced =
            PendingSourceSnapshot::create_new(&parent, OsStr::new(PENDING), b"original".to_vec())
                .unwrap()
                .sync_file()
                .unwrap();
        let pending = parent.outside().canonical_path().join(PENDING);
        let final_path = parent.outside().canonical_path().join(FINAL);
        match failure {
            "before-bytes" => fs::write(&pending, b"modified").unwrap(),
            "before-mode" => {
                fs::set_permissions(&pending, fs::Permissions::from_mode(0o644)).unwrap();
            }
            _ => {}
        }
        let called = Cell::new(false);
        let result = synced.install_with(OsStr::new(FINAL), |file, name| {
            called.set(true);
            if failure == "native" {
                fs::set_permissions(&pending, fs::Permissions::from_mode(0o644)).unwrap();
                return Err(PrivateFileError::Io(io::Error::from_raw_os_error(13)));
            }
            let installed = file.install_new(if failure == "wrong-name" {
                OsStr::new("wrong")
            } else {
                name
            })?;
            match failure {
                "wrong-parent" => {
                    let other = parent.create_private_child(OsStr::new("other"))?;
                    let other_file = PrivateFile::create_new(&other, name)?;
                    write_body(&other_file, b"original")?;
                    Ok(other_file)
                }
                "after-bytes" => {
                    fs::write(&final_path, b"modified")?;
                    Ok(installed)
                }
                "after-object" => {
                    fs::rename(&final_path, final_path.with_file_name("old"))?;
                    let mut copy = fs::OpenOptions::new();
                    copy.create_new(true)
                        .write(true)
                        .mode(0o600)
                        .open(&final_path)?
                        .write_all(b"original")?;
                    Ok(installed)
                }
                _ => Ok(installed),
            }
        });
        if failure == "native" {
            assert!(
                matches!(result, Err(SourceSnapshotError::File(PrivateFileError::Io(error))) if error.raw_os_error() == Some(13))
            );
        } else {
            assert!(result.is_err(), "{failure}");
        }
        assert_eq!(called.get(), !failure.starts_with("before"));
    }
}
