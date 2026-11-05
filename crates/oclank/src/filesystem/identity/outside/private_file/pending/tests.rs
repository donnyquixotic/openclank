use std::cell::Cell;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{Seek, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink};

use super::super::tests::{namespace, outside_base};
use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::outside::{OutsideDirectory, OutsideError};
use crate::fixture::Scratch;

fn invalidate(
    fixture: &Scratch,
    parent: &PrivateDirectory,
    name: &OsStr,
    change: &str,
) -> io::Result<()> {
    let file = parent.outside().canonical_path().join(name);
    match change {
        "mode" => fs::set_permissions(file, fs::Permissions::from_mode(0o644)),
        "links" => fs::hard_link(file, fixture.join("alias")),
        "name" => {
            fs::rename(&file, file.with_file_name("original"))?;
            fs::copy(file.with_file_name("original"), file)?;
            Ok(())
        }
        "parent" => fs::set_permissions(
            parent.outside().canonical_path(),
            fs::Permissions::from_mode(0o755),
        ),
        "data-alias" | "repository-alias" | "worktree-alias" => {
            fs::remove_file(fixture.join(change))?;
            fs::create_dir(fixture.join(change))
        }
        _ => Err(io::Error::other("unknown fixture change")),
    }
}

#[test]
fn pending_private_file_installation_keeps_original_object_cursor_and_native_names() {
    let fixture = Scratch::created("pending-install-native");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    let old = OsString::from_vec(b"pending-\xff".to_vec());
    let new = OsString::from_vec(b"final-\xfe".to_vec());
    let pending = PendingFile::create_new(&parent, &old).unwrap();
    let mut writer = pending.checked().file();
    writer.write_all(b"body\x00\xff").unwrap();
    let original = writer.metadata().unwrap();
    let installed = pending.install_new(&new).unwrap();
    let current = installed.file().metadata().unwrap();
    assert_eq!(
        (current.dev(), current.ino(), current.nlink()),
        (original.dev(), original.ino(), 1)
    );
    assert_eq!(installed.file().stream_position().unwrap(), 6);
    installed.recheck().unwrap();
    installed.sync_all().unwrap();
    installed.parent().sync_ancestors().unwrap();
    drop(installed);
    assert!(!parent.outside().canonical_path().join(old).exists());
    assert_eq!(
        fs::read(parent.outside().canonical_path().join(new)).unwrap(),
        b"body\x00\xff"
    );
}

#[test]
fn pending_private_file_installation_never_replaces_existing_targets_or_cleans_failures() {
    for kind in ["file", "directory", "link", "dangling", "same-name"] {
        let fixture = Scratch::created("pending-install-existing");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let pending = PendingFile::create_new(&parent, OsStr::new("pending")).unwrap();
        fs::write(
            parent.outside().canonical_path().join("pending"),
            b"same contents",
        )
        .unwrap();
        assert!(
            matches!(PendingFile::create_new(&parent,OsStr::new("pending")),Err(PrivateFileError::Io(error)) if error.kind()==io::ErrorKind::AlreadyExists)
        );
        let name = if kind == "same-name" {
            "pending"
        } else {
            "final"
        };
        let target = parent.outside().canonical_path().join(name);
        match kind {
            "file" => {
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&target)
                    .unwrap();
                fs::write(&target, b"same contents").unwrap();
            }
            "directory" => fs::create_dir(&target).unwrap(),
            "link" => symlink("pending", &target).unwrap(),
            "dangling" => symlink("missing", &target).unwrap(),
            "same-name" => {}
            _ => unreachable!(),
        }
        let original = fs::symlink_metadata(&target).unwrap();
        assert!(
            matches!(pending.install_new(OsStr::new(name)),Err(PrivateFileError::Io(error)) if error.kind()==io::ErrorKind::AlreadyExists)
        );
        assert_eq!(fs::symlink_metadata(&target).unwrap().ino(), original.ino());
        assert_eq!(
            fs::read(parent.outside().canonical_path().join("pending")).unwrap(),
            b"same contents"
        );
    }
}

#[test]
fn pending_private_file_installation_atomically_refuses_a_target_created_after_preflight() {
    let fixture = Scratch::created("pending-install-racer");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    let pending = PendingFile::create_new(&parent, OsStr::new("pending")).unwrap();
    let target = parent.outside().canonical_path().join("final");
    let result = pending.install_with(OsStr::new("final"), |directory, old, new| {
        fs::write(&target, b"racer")?;
        rename_new(directory, old, new)
    });
    assert!(
        matches!(result,Err(PrivateFileError::Io(error)) if error.kind()==io::ErrorKind::AlreadyExists)
    );
    assert_eq!(fs::read(target).unwrap(), b"racer");
    assert!(parent.outside().canonical_path().join("pending").exists());
}

#[test]
fn pending_private_file_installation_checks_names_and_original_proofs_before_rename_io() {
    for (index, name) in ["", ".", "..", "../escape", "one/two", "/absolute", "final/"]
        .iter()
        .enumerate()
    {
        let fixture = Scratch::created("pending-install-name");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let old = format!("pending-{index}");
        let pending = PendingFile::create_new(&parent, OsStr::new(&old)).unwrap();
        let called = Cell::new(false);
        assert!(
            pending
                .install_with(OsStr::new(name), |_, _, _| {
                    called.set(true);
                    Ok(())
                })
                .is_err()
        );
        assert!(!called.get());
        assert!(parent.outside().canonical_path().join(old).exists());
    }
    for change in [
        "mode",
        "links",
        "name",
        "parent",
        "data-alias",
        "repository-alias",
        "worktree-alias",
    ] {
        let fixture = Scratch::created("pending-install-precheck");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let pending = PendingFile::create_new(&parent, OsStr::new("pending")).unwrap();
        invalidate(&fixture, &parent, OsStr::new("pending"), change).unwrap();
        let called = Cell::new(false);
        assert!(
            pending
                .install_with(OsStr::new("final"), |_, _, _| {
                    called.set(true);
                    Ok(())
                })
                .is_err()
        );
        assert!(!called.get(), "{change}");
    }
}

#[test]
fn pending_private_file_installation_rechecks_the_moved_object_and_preserves_native_errors() {
    for change in [
        "mode",
        "links",
        "name",
        "parent",
        "data-alias",
        "repository-alias",
        "worktree-alias",
    ] {
        for point in ["during", "after"] {
            for native_failure in [false, true] {
                let fixture = Scratch::created("pending-install-recheck");
                let base = outside_base(&fixture).unwrap();
                let Some(parent) = namespace(&base).unwrap() else {
                    return;
                };
                let pending = PendingFile::create_new(&parent, OsStr::new("pending")).unwrap();
                let result = pending.install_with(OsStr::new("final"), |directory, old, new| {
                    if point == "during" {
                        invalidate(&fixture, &parent, old, change)?;
                    }
                    rename_new(directory, old, new)?;
                    if point == "after" {
                        invalidate(&fixture, &parent, new, change)?;
                    }
                    if native_failure {
                        Err(io::Error::from_raw_os_error(5))
                    } else {
                        Ok(())
                    }
                });
                if native_failure {
                    assert!(
                        matches!(result,Err(PrivateFileError::Io(error)) if error.raw_os_error()==Some(5))
                    );
                } else {
                    assert!(result.is_err(), "{change} {point}");
                }
                assert!(parent.outside().canonical_path().join("final").exists());
            }
        }
    }
}

#[test]
fn pending_private_file_installation_checks_the_actual_destination_outside_both_roots() {
    let fixture = Scratch::created("pending-install-containment");
    for name in ["repository", "worktree"] {
        fs::create_dir_all(fixture.join("data/bindings").join(name)).unwrap();
    }
    fs::set_permissions(
        fixture.join("data/bindings"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("data/bindings/repository")).unwrap();
    let worktree = DirectoryIdentity::open(&fixture.join("data/bindings/worktree")).unwrap();
    let base =
        OutsideDirectory::open_existing(&fixture.join("data"), &repository, &worktree).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    for name in ["repository", "worktree"] {
        let old = format!("pending-{name}");
        let pending = PendingFile::create_new(&parent, OsStr::new(&old)).unwrap();
        let called = Cell::new(false);
        let result = pending.install_with(OsStr::new(name), |_, _, _| {
            called.set(true);
            Ok(())
        });
        assert!(matches!(
            result,
            Err(PrivateFileError::Private(PrivateError::Outside(
                OutsideError::InsideRepository
            )))
        ));
        assert!(!called.get());
        assert!(parent.outside().canonical_path().join(old).exists());
    }
}
