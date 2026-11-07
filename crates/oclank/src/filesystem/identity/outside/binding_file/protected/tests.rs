use std::cell::{Cell, RefCell};
use std::fs::{self, OpenOptions};
use std::io::{self, Seek, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};

use super::*;
use crate::filesystem::identity::outside::OutsideDirectory;
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
use crate::filesystem::identity::{DirectoryIdentity, IdentityError};
use crate::fixture::Scratch;

pub(super) fn parent(
    fixture: &Scratch,
) -> Result<Option<Arc<PrivateDirectory>>, ProtectedSnapshotError> {
    for name in ["repository", "worktree", "data"] {
        fs::create_dir(fixture.join(name)).map_err(BindingFileError::from)?;
        symlink(name, fixture.join(format!("{name}-alias"))).map_err(BindingFileError::from)?;
    }
    let repository = DirectoryIdentity::open(&fixture.join("repository-alias"))
        .map_err(PrivateFileError::from)?;
    let worktree =
        DirectoryIdentity::open(&fixture.join("worktree-alias")).map_err(PrivateFileError::from)?;
    let base = OutsideDirectory::open_existing(&fixture.join("data-alias"), &repository, &worktree)
        .map_err(PrivateError::from)?;
    let result = PrivateDirectory::create(&base, OsStr::new("bindings"), InvocationUser::capture());
    let opened = base
        .open_child(OsStr::new("bindings"))
        .map_err(PrivateError::from)?;
    let kind = rustix::fs::fstatfs(&opened.native.directory().0)
        .map_err(io::Error::from)
        .map_err(BindingFileError::from)?
        .f_type;
    match result {
        Err(PrivateError::Protection(ProtectionError::UnsupportedProtection)) if kind != 0xef53 => {
            Ok(None)
        }
        result => result.map(Some).map_err(Into::into),
    }
}

fn payload(
    parent: &Arc<PrivateDirectory>,
    name: &OsStr,
    bytes: &[u8],
) -> Result<(), PrivateFileError> {
    let selected = PrivateFile::create_new(parent, name)?;
    let mut writer = selected.file();
    writer.write_all(bytes)?;
    selected.recheck()
}

fn invalidate(fixture: &Scratch, parent: &PrivateDirectory, kind: &str) -> io::Result<()> {
    let path = parent.outside().canonical_path().join("binding");
    match kind {
        "mode" => fs::set_permissions(&path, fs::Permissions::from_mode(0o644)),
        "links" => fs::hard_link(&path, fixture.join("alias")),
        "name" => {
            fs::rename(&path, path.with_file_name("old"))?;
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)?;
            Ok(())
        }
        "parent" => fs::set_permissions(
            parent.outside().canonical_path(),
            fs::Permissions::from_mode(0o755),
        ),
        "data-alias" | "repository-alias" | "worktree-alias" => {
            fs::remove_file(fixture.join(kind))?;
            fs::create_dir(fixture.join(kind))
        }
        _ => Err(io::Error::other("unknown fixture change")),
    }
}

#[test]
fn protected_binding_snapshot_bounds_original_unparsed_bytes_and_the_actual_read_position() {
    for length in [
        0,
        super::super::MAX_REPOSITORY_BINDING_BYTES,
        super::super::MAX_REPOSITORY_BINDING_BYTES + 2,
    ] {
        let fixture = Scratch::created("protected-snapshot-bounds");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let bytes = vec![b'x'; length];
        payload(&parent, OsStr::new("binding"), &bytes).unwrap();
        let result = ProtectedBindingSnapshot::open(&parent, OsStr::new("binding"));
        if length > super::super::MAX_REPOSITORY_BINDING_BYTES {
            assert!(matches!(
                result,
                Err(ProtectedSnapshotError::Read(BindingFileError::TooLarge))
            ));
            let file = PrivateFile::open(&parent, OsStr::new("binding")).unwrap();
            assert!(matches!(
                read_checked(&file, read_body),
                Err(ProtectedSnapshotError::Read(BindingFileError::TooLarge))
            ));
            assert_eq!(
                file.file().stream_position().unwrap(),
                super::super::MAX_REPOSITORY_BINDING_BYTES as u64 + 1
            );
        } else {
            let mut selected = result.unwrap();
            assert_eq!(selected.bytes(), bytes);
            selected.recheck().unwrap();
            selected.sync_durable().unwrap();
        }
    }
}

#[test]
fn protected_binding_snapshot_checks_all_private_evidence_before_body_reads() {
    for changed in [
        "mode",
        "links",
        "name",
        "parent",
        "data-alias",
        "repository-alias",
        "worktree-alias",
    ] {
        let fixture = Scratch::created("protected-snapshot-before");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        payload(&parent, OsStr::new("binding"), b"unparsed original").unwrap();
        let file = PrivateFile::open(&parent, OsStr::new("binding")).unwrap();
        invalidate(&fixture, &parent, changed).unwrap();
        let called = Cell::new(false);
        let result = read_checked(&file, |file| {
            called.set(true);
            read_body(file)
        });
        assert!(
            matches!(result, Err(ProtectedSnapshotError::File(_))),
            "{changed}"
        );
        assert!(!called.get(), "{changed}");
        assert_eq!(file.file().stream_position().unwrap(), 0);
    }
}

#[test]
fn protected_binding_snapshot_rechecks_private_evidence_after_body_reads() {
    for changed in [
        "mode",
        "links",
        "name",
        "parent",
        "data-alias",
        "repository-alias",
        "worktree-alias",
    ] {
        let fixture = Scratch::created("protected-snapshot-after");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        payload(&parent, OsStr::new("binding"), b"unparsed original").unwrap();
        let file = PrivateFile::open(&parent, OsStr::new("binding")).unwrap();
        let called = Cell::new(false);
        let result = read_checked(&file, |file| {
            called.set(true);
            let bytes = read_body(file)?;
            invalidate(&fixture, &parent, changed)?;
            Ok(bytes)
        });
        assert!(called.get());
        assert!(
            matches!(result, Err(ProtectedSnapshotError::File(_))),
            "{changed}"
        );
    }
}

#[test]
fn protected_binding_snapshot_keeps_original_bytes_and_object_on_changes() {
    for replacement in [
        b"modified".to_vec(),
        Vec::new(),
        vec![b'x'; super::super::MAX_REPOSITORY_BINDING_BYTES + 1],
    ] {
        let fixture = Scratch::created("protected-snapshot-bytes");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        payload(&parent, OsStr::new("binding"), b"original").unwrap();
        let mut selected = ProtectedBindingSnapshot::open(&parent, OsStr::new("binding")).unwrap();
        fs::write(
            parent.outside().canonical_path().join("binding"),
            &replacement,
        )
        .unwrap();
        if replacement.len() > super::super::MAX_REPOSITORY_BINDING_BYTES {
            assert!(matches!(
                selected.recheck(),
                Err(ProtectedSnapshotError::Read(BindingFileError::TooLarge))
            ));
        } else {
            assert!(matches!(
                selected.recheck(),
                Err(ProtectedSnapshotError::Changed)
            ));
        }
        assert_eq!(selected.bytes(), b"original");
    }
    let fixture = Scratch::created("protected-snapshot-object");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    payload(&parent, OsStr::new("binding"), b"original").unwrap();
    let mut selected = ProtectedBindingSnapshot::open(&parent, OsStr::new("binding")).unwrap();
    let path = parent.outside().canonical_path().join("binding");
    fs::rename(&path, path.with_file_name("old")).unwrap();
    payload(&parent, OsStr::new("binding"), b"original").unwrap();
    assert!(matches!(
        selected.recheck(),
        Err(ProtectedSnapshotError::File(PrivateFileError::Changed))
    ));
    assert_eq!(selected.bytes(), b"original");
}

#[test]
fn protected_binding_snapshot_syncs_file_then_all_parents_and_retries_without_a_cache() {
    for fail_at in ["file", "parents"] {
        let fixture = Scratch::created("protected-snapshot-retry");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        payload(&parent, OsStr::new("binding"), b"original").unwrap();
        let mut selected = ProtectedBindingSnapshot::open(&parent, OsStr::new("binding")).unwrap();
        let visited = RefCell::new(Vec::new());
        let result = selected.sync_with(
            |file| {
                visited.borrow_mut().push("file");
                if fail_at == "file" {
                    Err(PrivateFileError::Io(io::ErrorKind::PermissionDenied.into()))
                } else {
                    file.sync_all()
                }
            },
            |directory| {
                visited.borrow_mut().push("parents");
                if fail_at == "parents" {
                    Err(PrivateError::Outside(
                        IdentityError::Io(io::ErrorKind::PermissionDenied.into()).into(),
                    ))
                } else {
                    directory.sync_ancestors()
                }
            },
        );
        assert!(result.is_err());
        assert_eq!(
            *visited.borrow(),
            if fail_at == "file" {
                vec!["file"]
            } else {
                vec!["file", "parents"]
            }
        );
        visited.borrow_mut().clear();
        selected
            .sync_with(
                |file| {
                    visited.borrow_mut().push("file");
                    file.sync_all()
                },
                |directory| {
                    visited.borrow_mut().push("parents");
                    directory.sync_ancestors()
                },
            )
            .unwrap();
        assert_eq!(*visited.borrow(), ["file", "parents"]);
        assert_eq!(selected.bytes(), b"original");
    }
}

#[test]
fn protected_binding_snapshot_stops_before_parent_sync_on_changed_bytes_or_file_failure() {
    for fail_sync in [false, true] {
        let fixture = Scratch::created("protected-snapshot-file-sync");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        payload(&parent, OsStr::new("binding"), b"original").unwrap();
        let mut selected = ProtectedBindingSnapshot::open(&parent, OsStr::new("binding")).unwrap();
        let called = Cell::new(false);
        let result = selected.sync_with(
            |file| {
                file.sync_all()?;
                fs::write(
                    parent.outside().canonical_path().join("binding"),
                    b"modified",
                )?;
                if fail_sync {
                    Err(PrivateFileError::Io(io::ErrorKind::PermissionDenied.into()))
                } else {
                    Ok(())
                }
            },
            |_| {
                called.set(true);
                Ok(())
            },
        );
        assert!(!called.get());
        if fail_sync {
            assert!(
                matches!(result, Err(ProtectedSnapshotError::File(PrivateFileError::Io(error))) if error.kind() == io::ErrorKind::PermissionDenied)
            );
        } else {
            assert!(matches!(result, Err(ProtectedSnapshotError::Changed)));
        }
        assert_eq!(selected.bytes(), b"original");
    }
    let fixture = Scratch::created("protected-snapshot-before-sync");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    payload(&parent, OsStr::new("binding"), b"original").unwrap();
    let mut selected = ProtectedBindingSnapshot::open(&parent, OsStr::new("binding")).unwrap();
    fs::write(
        parent.outside().canonical_path().join("binding"),
        b"modified",
    )
    .unwrap();
    let file_called = Cell::new(false);
    let parents_called = Cell::new(false);
    let result = selected.sync_with(
        |_| {
            file_called.set(true);
            Ok(())
        },
        |_| {
            parents_called.set(true);
            Ok(())
        },
    );
    assert!(matches!(result, Err(ProtectedSnapshotError::Changed)));
    assert!(!file_called.get());
    assert!(!parents_called.get());
}

#[test]
fn protected_binding_snapshot_rechecks_after_ancestor_sync_and_preserves_directory_errors() {
    for fail_sync in [false, true] {
        let fixture = Scratch::created("protected-snapshot-directory-sync");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        payload(&parent, OsStr::new("binding"), b"original").unwrap();
        let mut selected = ProtectedBindingSnapshot::open(&parent, OsStr::new("binding")).unwrap();
        let result = selected.sync_with(PrivateFile::sync_all, |directory| {
            directory.sync_ancestors()?;
            fs::write(
                parent.outside().canonical_path().join("binding"),
                b"modified",
            )
            .map_err(IdentityError::from)
            .map_err(super::super::super::OutsideError::from)?;
            if fail_sync {
                Err(PrivateError::Outside(
                    IdentityError::Io(io::ErrorKind::PermissionDenied.into()).into(),
                ))
            } else {
                Ok(())
            }
        });
        if fail_sync {
            assert!(matches!(result, Err(ProtectedSnapshotError::Directory(_))));
        } else {
            assert!(matches!(result, Err(ProtectedSnapshotError::Changed)));
        }
        assert_eq!(selected.bytes(), b"original");
    }
}

#[test]
fn protected_binding_snapshot_preserves_native_names_and_binary_original_bytes() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let fixture = Scratch::created("protected-snapshot-native");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    let name = OsString::from_vec(b"binding-\xff".to_vec());
    payload(&parent, &name, b"\xff\0\xfe").unwrap();
    payload(&parent, OsStr::new("binding-�"), b"wrong").unwrap();
    let mut selected = ProtectedBindingSnapshot::open(&parent, &name).unwrap();
    assert_eq!(selected.bytes(), b"\xff\0\xfe");
    selected.sync_durable().unwrap();
}

mod frame;
