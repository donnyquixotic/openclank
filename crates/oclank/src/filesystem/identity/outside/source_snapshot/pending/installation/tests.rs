use std::cell::Cell;
use std::fs;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use super::*;
use crate::filesystem::identity::outside::source_snapshot::pending::PendingSourceSnapshot;
use crate::filesystem::identity::outside::source_snapshot::tests::parent;
use crate::fixture::Scratch;

const PENDING: &str = ".pending-00000000000000000000000000000001";
const TARGET: &str = "target.toml";

fn original(
    parent: &Arc<PrivateDirectory>,
    bytes: Option<&[u8]>,
) -> Result<SourceSnapshot, SourceSnapshotError> {
    if let Some(bytes) = bytes {
        let file = PrivateFile::create_new(parent, OsStr::new(TARGET))?;
        let mut writer = file.file();
        writer.write_all(bytes)?;
    }
    SourceSnapshot::open(parent, OsStr::new(TARGET))
}

fn prepared(
    parent: &Arc<PrivateDirectory>,
) -> Result<SyncedPendingSourceSnapshot, SourceSnapshotError> {
    PendingSourceSnapshot::create_new(parent, OsStr::new(PENDING), b"new".to_vec())?.sync_file()
}

#[test]
fn observed_source_installation_public_paths_preserve_the_original_pending_object_and_exact_bytes()
{
    for present in [false, true] {
        let fixture = Scratch::created("observed-source-install");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let target = original(&parent, present.then_some(b"old".as_slice())).unwrap();
        let pending = prepared(&parent).unwrap();
        let descriptor = pending.0.file.checked().file().as_raw_fd();
        let inode = pending.0.file.checked().file().metadata().unwrap().ino();
        let mut installed = pending.install_observed(target).unwrap();
        assert_eq!(installed.bytes(), Some(b"new".as_slice()));
        let Observation::Present { file, .. } = &installed.0 else {
            panic!("expected installed source");
        };
        assert_eq!(file.file().as_raw_fd(), descriptor);
        assert_eq!(file.file().metadata().unwrap().ino(), inode);
        assert_eq!(file.file().metadata().unwrap().nlink(), 1);
        assert!(!parent.outside().canonical_path().join(PENDING).exists());
        installed.recheck().unwrap();
        installed.sync_durable().unwrap();
    }
}

#[test]
fn observed_source_installation_refuses_changed_pending_and_target_observations_before_native_io() {
    for changed in [
        "pending-bytes",
        "target-bytes",
        "target-object",
        "appeared",
        "parent",
    ] {
        let fixture = Scratch::created("observed-source-preconditions");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let target = original(
            &parent,
            (changed != "appeared").then_some(b"old".as_slice()),
        )
        .unwrap();
        let pending = prepared(&parent).unwrap();
        let path = parent.outside().canonical_path().join(TARGET);
        match changed {
            "pending-bytes" => {
                fs::write(parent.outside().canonical_path().join(PENDING), b"bad").unwrap();
            }
            "target-bytes" => fs::write(&path, b"bad").unwrap(),
            "target-object" => {
                fs::rename(&path, path.with_file_name("old")).unwrap();
                let file = PrivateFile::create_new(&parent, OsStr::new(TARGET)).unwrap();
                let mut writer = file.file();
                writer.write_all(b"old").unwrap();
            }
            "appeared" => {
                PrivateFile::create_new(&parent, OsStr::new(TARGET)).unwrap();
            }
            _ => fs::set_permissions(
                parent.outside().canonical_path(),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap(),
        }
        let called = Cell::new(false);
        let result = pending.install_with_observation(
            target,
            |_, _| {
                called.set(true);
                Err(io::Error::other("unexpected create").into())
            },
            |_, _| {
                called.set(true);
                Err(io::Error::other("unexpected replace").into())
            },
        );
        assert!(result.is_err(), "{changed}");
        assert!(!called.get(), "{changed}");
    }
}

#[test]
fn observed_source_installation_requires_the_same_original_namespace_before_either_native_operation()
 {
    for present in [false, true] {
        let fixture = Scratch::created("observed-source-origin");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let other = parent.create_private_child(OsStr::new("other")).unwrap();
        let target = original(&other, present.then_some(b"old".as_slice())).unwrap();
        let pending = prepared(&parent).unwrap();
        let called = Cell::new(false);
        let result = pending.install_with_observation(
            target,
            |_, _| {
                called.set(true);
                Err(io::Error::other("unexpected create").into())
            },
            |_, _| {
                called.set(true);
                Err(io::Error::other("unexpected replace").into())
            },
        );
        assert!(matches!(result, Err(SourceSnapshotError::Changed)));
        assert!(!called.get());
    }
}

#[test]
fn observed_source_installation_checks_retired_original_bytes_after_native_replacement_without_rollback()
 {
    let fixture = Scratch::created("observed-source-retired-bytes");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    let target = original(&parent, Some(b"old")).unwrap();
    let mut retained_writer = fs::OpenOptions::new()
        .write(true)
        .open(parent.outside().canonical_path().join(TARGET))
        .unwrap();
    let pending = prepared(&parent).unwrap();
    let result =
        pending.install_with_observation(target, PendingFile::install_new, |pending, original| {
            let installed = pending.install_replacing(original)?;
            retained_writer.write_all(b"bad")?;
            Ok(installed)
        });
    assert!(matches!(result, Err(SourceSnapshotError::Changed)));
    assert_eq!(
        fs::read(parent.outside().canonical_path().join(TARGET)).unwrap(),
        b"new"
    );
    assert!(!parent.outside().canonical_path().join(PENDING).exists());
}

#[test]
fn observed_source_installation_guards_retired_reads_and_preserves_native_read_failures() {
    for changed in ["before", "after", "native"] {
        let fixture = Scratch::created("observed-source-retired-read");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let target = PrivateFile::create_new(&parent, OsStr::new(TARGET)).unwrap();
        let pending = PendingFile::create_new(&parent, OsStr::new(PENDING)).unwrap();
        let (_current, retired) = pending
            .install_replacing(target)
            .unwrap()
            .into_parts()
            .unwrap();
        if changed == "before" {
            retired
                .file()
                .set_permissions(fs::Permissions::from_mode(0o644))
                .unwrap();
        }
        let called = Cell::new(false);
        let result = require_retired_bytes(&retired, b"", |_| {
            called.set(true);
            retired
                .file()
                .set_permissions(fs::Permissions::from_mode(0o644))
                .unwrap();
            if changed == "native" {
                Err(io::Error::from_raw_os_error(13).into())
            } else {
                Ok(Vec::new())
            }
        });
        if changed == "native" {
            assert!(
                matches!(result, Err(SourceSnapshotError::Io(error)) if error.raw_os_error() == Some(13))
            );
        } else {
            assert!(result.is_err(), "{changed}");
        }
        assert_eq!(called.get(), changed != "before");
    }
}

#[test]
fn observed_source_installation_preserves_absent_target_racers_and_native_errors() {
    for present in [false, true] {
        let fixture = Scratch::created("observed-source-native-error");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let target = original(&parent, present.then_some(b"old".as_slice())).unwrap();
        let pending = prepared(&parent).unwrap();
        let result = pending.install_with_observation(
            target,
            |pending, name| {
                let file = PrivateFile::create_new(&parent, name)?;
                let mut writer = file.file();
                writer.write_all(b"racer")?;
                pending.install_new(name)
            },
            |pending, original| {
                let _installed = pending.install_replacing(original)?;
                fs::set_permissions(
                    parent.outside().canonical_path(),
                    fs::Permissions::from_mode(0o755),
                )?;
                Err(PrivateFileError::Io(io::Error::from_raw_os_error(13)))
            },
        );
        if present {
            assert!(
                matches!(result, Err(SourceSnapshotError::File(PrivateFileError::Io(error))) if error.raw_os_error() == Some(13))
            );
        } else {
            assert!(
                matches!(result, Err(SourceSnapshotError::File(PrivateFileError::Io(error))) if error.kind() == io::ErrorKind::AlreadyExists)
            );
        }
        assert_eq!(
            fs::read(parent.outside().canonical_path().join(TARGET)).unwrap(),
            if present {
                b"new".as_slice()
            } else {
                b"racer".as_slice()
            }
        );
    }
}

#[test]
fn observed_source_installation_refuses_changed_final_bytes_and_reappearing_pending_names() {
    for present in [false, true] {
        for change_bytes in [false, true] {
            let fixture = Scratch::created("observed-source-postconditions");
            let Some(parent) = parent(&fixture).unwrap() else {
                return;
            };
            let target = original(&parent, present.then_some(b"old".as_slice())).unwrap();
            let pending = prepared(&parent).unwrap();
            let change = || {
                if change_bytes {
                    fs::write(parent.outside().canonical_path().join(TARGET), b"bad").unwrap();
                } else {
                    PrivateFile::create_new(&parent, OsStr::new(PENDING)).unwrap();
                }
            };
            let result = pending.install_with_observation(
                target,
                |pending, name| {
                    let installed = pending.install_new(name)?;
                    change();
                    Ok(installed)
                },
                |pending, original| {
                    let installed = pending.install_replacing(original)?;
                    change();
                    Ok(installed)
                },
            );
            if present && !change_bytes {
                assert!(matches!(
                    result,
                    Err(SourceSnapshotError::File(PrivateFileError::Changed))
                ));
            } else {
                assert!(matches!(result, Err(SourceSnapshotError::Changed)));
            }
        }
    }
}

#[test]
fn observed_source_installation_reads_the_complete_one_mib_retired_body() {
    let fixture = Scratch::created("observed-source-retired-bound");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    let bytes = vec![b'x'; 1_048_576];
    let target = original(&parent, Some(&bytes)).unwrap();
    let pending = prepared(&parent).unwrap();
    let mut installed = pending.install_observed(target).unwrap();
    assert_eq!(installed.bytes(), Some(b"new".as_slice()));
    installed.recheck().unwrap();
}

#[test]
fn observed_source_installation_requires_the_exact_selected_name_and_parent_after_native_io() {
    for wrong_parent in [false, true] {
        let fixture = Scratch::created("observed-source-installed-location");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let target = original(&parent, None).unwrap();
        let pending = prepared(&parent).unwrap();
        let other = parent.create_private_child(OsStr::new("other")).unwrap();
        let result = pending.install_with_observation(
            target,
            |pending, _| {
                if wrong_parent {
                    let file = PrivateFile::create_new(&other, OsStr::new(TARGET))?;
                    let mut writer = file.file();
                    writer.write_all(b"new")?;
                    Ok(file)
                } else {
                    pending.install_new(OsStr::new("wrong.toml"))
                }
            },
            PendingFile::install_replacing,
        );
        assert!(matches!(
            result,
            Err(SourceSnapshotError::File(PrivateFileError::Changed))
        ));
    }
}
