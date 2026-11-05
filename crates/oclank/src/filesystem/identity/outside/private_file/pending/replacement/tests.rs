use std::cell::Cell;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use super::*;
use crate::filesystem::identity::outside::private_file::tests::{namespace, outside_base};
use crate::filesystem::identity::protection::InvocationUser;
use crate::fixture::Scratch;

fn files(parent: &Arc<PrivateDirectory>) -> Result<(PendingFile, PrivateFile), PrivateFileError> {
    let pending = PendingFile::create_new(parent, OsStr::new("pending"))?;
    let mut writer = pending.checked().file();
    writer.write_all(b"new")?;
    let created = PrivateFile::create_new(parent, OsStr::new("target"))?;
    let mut writer = created.file();
    writer.write_all(b"old")?;
    drop(created);
    let original = PrivateFile::open(parent, OsStr::new("target"))?;
    Ok((pending, original))
}

fn invalidate(
    fixture: &Scratch,
    parent: &PrivateDirectory,
    name: &str,
    kind: &str,
) -> io::Result<()> {
    let path = parent.outside().canonical_path().join(name);
    match kind {
        "mode" => fs::set_permissions(path, fs::Permissions::from_mode(0o644)),
        "links" => fs::hard_link(path, fixture.join("alias")),
        "name" => {
            fs::rename(&path, path.with_file_name("saved"))?;
            fs::copy(path.with_file_name("saved"), path)?;
            Ok(())
        }
        "parent" => fs::set_permissions(
            parent.outside().canonical_path(),
            fs::Permissions::from_mode(0o755),
        ),
        _ => {
            fs::remove_file(fixture.join(kind))?;
            fs::create_dir(fixture.join(kind))
        }
    }
}

#[test]
fn atomic_private_replacement_public_path_retains_both_descriptors_inodes_cursors_and_bytes() {
    let fixture = Scratch::created("private-replacement-originals");
    let base = outside_base(&fixture).unwrap();
    let Some(parent) = namespace(&base).unwrap() else {
        return;
    };
    let (pending, original) = files(&parent).unwrap();
    let new_fd = pending.checked().file().as_raw_fd();
    let old_fd = original.file().as_raw_fd();
    let new_inode = pending.checked().file().metadata().unwrap().ino();
    let old_inode = original.file().metadata().unwrap().ino();
    original
        .file()
        .set_permissions(fs::Permissions::from_mode(0o400))
        .unwrap();
    let mut old_cursor = original.file();
    old_cursor.seek(SeekFrom::Start(1)).unwrap();
    let replaced = pending.install_replacing(original).unwrap();
    replaced.recheck().unwrap();
    let (installed, retired) = replaced.into_parts().unwrap();
    assert_eq!(installed.file().as_raw_fd(), new_fd);
    assert_eq!(retired.file().as_raw_fd(), old_fd);
    assert_eq!(installed.file().metadata().unwrap().ino(), new_inode);
    assert_eq!(retired.file().metadata().unwrap().ino(), old_inode);
    assert_eq!(installed.file().metadata().unwrap().nlink(), 1);
    assert_eq!(retired.file().metadata().unwrap().nlink(), 0);
    assert_eq!(installed.file().stream_position().unwrap(), 3);
    assert_eq!(retired.file().stream_position().unwrap(), 1);
    assert_eq!(
        fs::read(parent.outside().canonical_path().join("target")).unwrap(),
        b"new"
    );
    assert!(!parent.outside().canonical_path().join("pending").exists());
    let mut reader = retired.file();
    reader.rewind().unwrap();
    let mut old_bytes = Vec::new();
    reader.read_to_end(&mut old_bytes).unwrap();
    assert_eq!(old_bytes, b"old");
    assert!(reader.write_all(b"changed").is_err());
    retired.recheck().unwrap();
    installed.recheck().unwrap();
}

#[test]
fn atomic_private_replacement_rejects_changed_originals_before_the_native_operation() {
    for name in ["pending", "target"] {
        for kind in [
            "mode",
            "links",
            "name",
            "parent",
            "data-alias",
            "repository-alias",
            "worktree-alias",
        ] {
            let fixture = Scratch::created("private-replacement-preconditions");
            let base = outside_base(&fixture).unwrap();
            let Some(parent) = namespace(&base).unwrap() else {
                return;
            };
            let (pending, original) = files(&parent).unwrap();
            invalidate(&fixture, &parent, name, kind).unwrap();
            let called = Cell::new(false);
            let result = pending.replace_with(original, |_, _, _| {
                called.set(true);
                Ok(())
            });
            assert!(result.is_err(), "{name} {kind}");
            assert!(!called.get(), "{name} {kind}");
        }
    }
}

#[test]
fn atomic_private_replacement_requires_one_original_namespace_and_distinct_objects() {
    for kind in ["foreign", "reopened", "same-object"] {
        let fixture = Scratch::created("private-replacement-location");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let (pending, _original) = files(&parent).unwrap();
        let original = match kind {
            "foreign" => {
                let other = parent.create_private_child(OsStr::new("other")).unwrap();
                PrivateFile::create_new(&other, OsStr::new("target")).unwrap()
            }
            "reopened" => {
                let reopened = PrivateDirectory::open(
                    &base,
                    OsStr::new("bindings"),
                    InvocationUser::capture(),
                )
                .unwrap();
                PrivateFile::open(&reopened, OsStr::new("target")).unwrap()
            }
            _ => PrivateFile::open(&parent, OsStr::new("pending")).unwrap(),
        };
        let called = Cell::new(false);
        let result = pending.replace_with(original, |_, _, _| {
            called.set(true);
            Ok(())
        });
        assert!(matches!(result, Err(PrivateFileError::Changed)), "{kind}");
        assert!(!called.get(), "{kind}");
    }
}

#[test]
fn atomic_private_replacement_checks_both_postconditions_after_successful_native_io() {
    for kind in [
        "new-mode",
        "new-links",
        "new-object",
        "old-mode",
        "old-linked",
        "parent",
        "no-rename",
    ] {
        let fixture = Scratch::created("private-replacement-postconditions");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let (pending, original) = files(&parent).unwrap();
        let old_handle = original.file().try_clone().unwrap();
        let result = pending.replace_with(original, |directory, from, to| {
            if kind == "old-linked" {
                fs::hard_link(
                    parent.outside().canonical_path().join(to),
                    fixture.join("retired-alias"),
                )?;
            }
            if kind != "no-rename" {
                rename_existing(directory, from, to)?;
            }
            match kind {
                "new-mode" => invalidate(&fixture, &parent, "target", "mode")?,
                "new-links" => invalidate(&fixture, &parent, "target", "links")?,
                "new-object" => invalidate(&fixture, &parent, "target", "name")?,
                "old-mode" => old_handle.set_permissions(fs::Permissions::from_mode(0o644))?,
                "parent" => invalidate(&fixture, &parent, "target", "parent")?,
                _ => {}
            }
            Ok(())
        });
        assert!(result.is_err(), "{kind}");
    }
}

#[test]
fn atomic_private_replacement_preserves_native_failure_before_later_guard_errors_without_cleanup() {
    for renamed in [false, true] {
        let fixture = Scratch::created("private-replacement-native-failure");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let (pending, original) = files(&parent).unwrap();
        let result = pending.replace_with(original, |directory, from, to| {
            if renamed {
                rename_existing(directory, from, to)?;
            }
            invalidate(&fixture, &parent, "target", "parent")?;
            Err(io::Error::from_raw_os_error(13))
        });
        assert!(
            matches!(result, Err(PrivateFileError::Io(error)) if error.raw_os_error() == Some(13))
        );
        let target = parent.outside().canonical_path().join("target");
        assert_eq!(
            fs::read(target).unwrap(),
            if renamed { b"new" } else { b"old" }
        );
        assert_eq!(
            parent.outside().canonical_path().join("pending").exists(),
            !renamed
        );
    }
}

#[test]
fn atomic_private_replacement_rechecks_held_originals_before_exposing_parts() {
    for kind in ["new-mode", "old-mode", "parent", "new-object"] {
        let fixture = Scratch::created("private-replacement-held");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let (pending, original) = files(&parent).unwrap();
        let replaced = pending.install_replacing(original).unwrap();
        match kind {
            "new-mode" => invalidate(&fixture, &parent, "target", "mode").unwrap(),
            "new-object" => invalidate(&fixture, &parent, "target", "name").unwrap(),
            "old-mode" => replaced
                .retired
                .file()
                .set_permissions(fs::Permissions::from_mode(0o644))
                .unwrap(),
            _ => invalidate(&fixture, &parent, "target", "parent").unwrap(),
        }
        assert!(replaced.recheck().is_err(), "{kind}");
        assert!(replaced.into_parts().is_err(), "{kind}");
    }
}

#[test]
fn atomic_private_replacement_retired_parts_keep_their_original_namespace_proof() {
    for kind in ["parent", "data-alias", "repository-alias", "worktree-alias"] {
        let fixture = Scratch::created("private-replacement-retired-parent");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let (pending, original) = files(&parent).unwrap();
        let (_installed, retired) = pending
            .install_replacing(original)
            .unwrap()
            .into_parts()
            .unwrap();
        invalidate(&fixture, &parent, "target", kind).unwrap();
        assert!(retired.recheck().is_err(), "{kind}");
    }
}

#[test]
fn atomic_private_replacement_rejects_reappearing_pending_files_and_dangling_links_without_cleanup()
{
    for dangling in [false, true] {
        for during_rename in [false, true] {
            let fixture = Scratch::created("private-replacement-pending-absence");
            let base = outside_base(&fixture).unwrap();
            let Some(parent) = namespace(&base).unwrap() else {
                return;
            };
            let (pending, original) = files(&parent).unwrap();
            let path = parent.outside().canonical_path().join("pending");
            let create = || {
                if dangling {
                    std::os::unix::fs::symlink("missing", &path).unwrap();
                } else {
                    fs::write(&path, b"racer").unwrap();
                }
            };
            let result = pending.replace_with(original, |directory, from, to| {
                rename_existing(directory, from, to)?;
                if during_rename {
                    create();
                }
                Ok(())
            });
            if during_rename {
                assert!(matches!(result, Err(PrivateFileError::Changed)));
            } else {
                let replaced = result.unwrap();
                create();
                assert!(matches!(replaced.recheck(), Err(PrivateFileError::Changed)));
                assert!(matches!(
                    replaced.into_parts(),
                    Err(PrivateFileError::Changed)
                ));
            }
            assert!(fs::symlink_metadata(&path).is_ok());
            assert_eq!(
                fs::read(parent.outside().canonical_path().join("target")).unwrap(),
                b"new"
            );
        }
    }
}

#[test]
fn atomic_private_replacement_guards_pending_absence_and_preserves_native_lookup_errors() {
    for change in ["before", "after", "native"] {
        let fixture = Scratch::created("private-replacement-absence-guards");
        let base = outside_base(&fixture).unwrap();
        let Some(parent) = namespace(&base).unwrap() else {
            return;
        };
        let path = parent.outside().canonical_path();
        if change == "before" {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let called = Cell::new(false);
        let result = require_absent_with(&parent, || {
            called.set(true);
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
            Err(io::Error::from_raw_os_error(if change == "native" {
                13
            } else {
                2
            }))
        });
        assert_eq!(called.get(), change != "before");
        if change == "native" {
            assert!(
                matches!(result, Err(PrivateFileError::Io(error)) if error.raw_os_error() == Some(13))
            );
        } else {
            assert!(result.is_err());
        }
    }
}
