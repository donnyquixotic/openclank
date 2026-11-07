use std::cell::Cell;
use std::fs::{self, FileTimes, OpenOptions};
use std::io::{Cursor, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};

use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::outside::OutsideDirectory;
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
use crate::fixture::Scratch;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) fn parent(fixture: &Scratch) -> TestResult<Option<Arc<PrivateDirectory>>> {
    for name in ["repository", "worktree", "data"] {
        fs::create_dir(fixture.join(name))?;
        symlink(name, fixture.join(format!("{name}-alias")))?;
    }
    let repository = DirectoryIdentity::open(&fixture.join("repository-alias"))?;
    let worktree = DirectoryIdentity::open(&fixture.join("worktree-alias"))?;
    let data =
        OutsideDirectory::open_existing(&fixture.join("data-alias"), &repository, &worktree)?;
    let result = PrivateDirectory::create(&data, OsStr::new("rules"), InvocationUser::capture());
    let held = data.open_child(OsStr::new("rules"))?;
    let kind = rustix::fs::fstatfs(&held.native.directory().0)?.f_type;
    match result {
        Err(PrivateError::Protection(ProtectionError::UnsupportedProtection)) if kind != 0xef53 => {
            Ok(None)
        }
        result => Ok(Some(result?)),
    }
}

fn payload(parent: &Arc<PrivateDirectory>, bytes: &[u8]) -> TestResult<()> {
    let file = PrivateFile::create_new(parent, OsStr::new("source"))?;
    let mut writer = file.file();
    writer.write_all(bytes)?;
    file.recheck()?;
    Ok(())
}

fn invalidate(fixture: &Scratch, parent: &PrivateDirectory, kind: &str) -> io::Result<()> {
    let path = parent.outside().canonical_path().join("source");
    match kind {
        "mode" => fs::set_permissions(path, fs::Permissions::from_mode(0o644)),
        "links" => fs::hard_link(path, fixture.join("alias")),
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
        "namespace" => fs::rename(
            parent.outside().canonical_path(),
            parent
                .outside()
                .canonical_path()
                .with_file_name("old-rules"),
        ),
        "data-alias" | "repository-alias" | "worktree-alias" => {
            fs::remove_file(fixture.join(kind))?;
            fs::create_dir(fixture.join(kind))
        }
        _ => Err(io::Error::other("unknown fixture change")),
    }
}

#[test]
fn trusted_source_snapshot_keeps_raw_bytes_with_a_one_mib_bound_and_native_names() {
    assert_eq!(MAX_SOURCE_BYTES, 1_048_576);
    for length in [0, MAX_SOURCE_BYTES, MAX_SOURCE_BYTES + 1] {
        let fixture = Scratch::created("source-snapshot-bound");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let name = OsStr::from_bytes(b"source-\xff");
        let file = PrivateFile::create_new(&parent, name).unwrap();
        let bytes = vec![0xff; length];
        let mut writer = file.file();
        writer.write_all(&bytes).unwrap();
        let result = SourceSnapshot::open(&parent, name);
        if length > MAX_SOURCE_BYTES {
            assert!(matches!(result, Err(SourceSnapshotError::TooLarge)));
            assert!(matches!(
                read_checked(&file, read_body),
                Err(SourceSnapshotError::TooLarge)
            ));
            assert_eq!(
                writer.stream_position().unwrap(),
                MAX_SOURCE_BYTES as u64 + 1
            );
        } else {
            let mut selected = result.unwrap();
            assert_eq!(selected.bytes(), Some(bytes.as_slice()));
            selected.recheck().unwrap();
            selected.sync_durable().unwrap();
            selected.sync_durable().unwrap();
        }
    }
    let mut reader = Cursor::new(vec![b'x'; MAX_SOURCE_BYTES + 40]);
    reader.set_position(MAX_SOURCE_BYTES as u64);
    assert!(matches!(
        read_bytes(&mut reader),
        Err(SourceSnapshotError::TooLarge)
    ));
    assert_eq!(reader.position(), MAX_SOURCE_BYTES as u64 + 1);
}

#[test]
fn trusted_source_snapshot_absence_is_exact_and_never_adopts_a_new_entry() {
    for kind in ["file", "directory", "symlink", "dangling"] {
        let fixture = Scratch::created("source-snapshot-absence");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let mut selected = SourceSnapshot::open(&parent, OsStr::new("source")).unwrap();
        assert_eq!(selected.bytes(), None);
        selected.sync_durable().unwrap();
        let path = parent.outside().canonical_path().join("source");
        match kind {
            "file" => payload(&parent, b"").unwrap(),
            "directory" => fs::create_dir(path).unwrap(),
            "symlink" => symlink(".", path).unwrap(),
            _ => symlink("missing", path).unwrap(),
        }
        assert!(
            matches!(selected.recheck(), Err(SourceSnapshotError::Changed)),
            "{kind}"
        );
        assert_eq!(selected.bytes(), None);
        let called = Cell::new(false);
        assert!(
            selected
                .sync_with(
                    |_| {
                        called.set(true);
                        Ok(())
                    },
                    |_| {
                        called.set(true);
                        Ok(())
                    }
                )
                .is_err()
        );
        assert!(!called.get());
    }
}

#[test]
fn trusted_source_snapshot_rejects_invalid_initial_objects_and_parent_proofs() {
    for kind in [
        "mode",
        "links",
        "directory",
        "symlink",
        "dangling",
        "parent",
        "data-alias",
    ] {
        let fixture = Scratch::created("source-snapshot-invalid");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        let path = parent.outside().canonical_path().join("source");
        match kind {
            "directory" => fs::create_dir(path).unwrap(),
            "symlink" => symlink(".", path).unwrap(),
            "dangling" => symlink("missing", path).unwrap(),
            _ => {
                payload(&parent, b"unread input").unwrap();
                invalidate(&fixture, &parent, kind).unwrap();
            }
        }
        assert!(
            SourceSnapshot::open(&parent, OsStr::new("source")).is_err(),
            "{kind}"
        );
    }
    let fixture = Scratch::created("source-snapshot-invalid-name");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    for name in ["", ".", "..", "nested/file", "/absolute"] {
        assert!(SourceSnapshot::open(&parent, OsStr::new(name)).is_err());
    }
}

#[test]
fn trusted_source_snapshot_checks_original_private_evidence_before_and_after_body_reads() {
    for kind in [
        "mode",
        "links",
        "name",
        "parent",
        "namespace",
        "data-alias",
        "repository-alias",
        "worktree-alias",
    ] {
        for before in [false, true] {
            let fixture = Scratch::created("source-snapshot-read-guards");
            let Some(parent) = parent(&fixture).unwrap() else {
                return;
            };
            payload(&parent, b"retained").unwrap();
            let file = PrivateFile::open(&parent, OsStr::new("source")).unwrap();
            if before {
                invalidate(&fixture, &parent, kind).unwrap();
            }
            let called = Cell::new(false);
            let result = read_checked(&file, |_| {
                called.set(true);
                if !before {
                    invalidate(&fixture, &parent, kind).unwrap();
                }
                Ok(b"retained".to_vec())
            });
            assert!(result.is_err(), "{kind} {before}");
            assert_eq!(called.get(), !before);
        }
    }
}

#[test]
fn trusted_source_snapshot_preserves_read_errors_over_later_proof_failures() {
    let fixture = Scratch::created("source-snapshot-read-error");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    payload(&parent, b"original").unwrap();
    let file = PrivateFile::open(&parent, OsStr::new("source")).unwrap();
    let error = read_checked(&file, |_| {
        invalidate(&fixture, &parent, "mode").unwrap();
        Err(io::Error::from_raw_os_error(13).into())
    })
    .unwrap_err();
    assert!(matches!(error, SourceSnapshotError::Io(error) if error.raw_os_error() == Some(13)));
}

#[test]
fn trusted_source_snapshot_compares_exact_original_bytes_not_length_time_or_new_objects() {
    for kind in [
        "same-length",
        "longer",
        "shorter",
        "replacement",
        "disappeared",
    ] {
        let fixture = Scratch::created("source-snapshot-original-bytes");
        let Some(parent) = parent(&fixture).unwrap() else {
            return;
        };
        payload(&parent, b"a = 1\n").unwrap();
        let mut selected = SourceSnapshot::open(&parent, OsStr::new("source")).unwrap();
        let path = parent.outside().canonical_path().join("source");
        let original = fs::metadata(&path).unwrap();
        match kind {
            "same-length" => fs::write(&path, b"a = 2\n").unwrap(),
            "longer" => fs::write(&path, b"a = 1\n# comment").unwrap(),
            "shorter" => fs::write(&path, b"").unwrap(),
            "replacement" => {
                fs::rename(&path, path.with_file_name("old")).unwrap();
                payload(&parent, b"a = 1\n").unwrap();
            }
            _ => fs::remove_file(&path).unwrap(),
        }
        if kind != "disappeared" {
            File::open(path)
                .unwrap()
                .set_times(FileTimes::new().set_modified(original.modified().unwrap()))
                .unwrap();
        }
        assert!(selected.recheck().is_err(), "{kind}");
        assert_eq!(selected.bytes(), Some(b"a = 1\n".as_slice()));
        assert!(selected.sync_durable().is_err());
    }
}

#[test]
fn trusted_source_snapshot_checks_absence_around_lookup_and_retains_native_causes() {
    for changed in [
        "parent",
        "namespace",
        "data-alias",
        "repository-alias",
        "worktree-alias",
    ] {
        for before in [false, true] {
            let fixture = Scratch::created("source-snapshot-absence-guards");
            let Some(parent) = parent(&fixture).unwrap() else {
                return;
            };
            if before {
                invalidate(&fixture, &parent, changed).unwrap();
            }
            let called = Cell::new(false);
            let result = check_absent(&parent, || {
                called.set(true);
                if !before {
                    invalidate(&fixture, &parent, changed).unwrap();
                }
                Err(io::Error::from(io::ErrorKind::NotFound))
            });
            assert!(result.is_err(), "{changed} {before}");
            assert_eq!(called.get(), !before);
        }
    }
    let fixture = Scratch::created("source-snapshot-absence-native-error");
    let Some(parent) = parent(&fixture).unwrap() else {
        return;
    };
    let result = check_absent(&parent, || {
        invalidate(&fixture, &parent, "parent").unwrap();
        Err(io::Error::from_raw_os_error(13))
    });
    assert!(
        matches!(result, Err(SourceSnapshotError::Io(error)) if error.raw_os_error() == Some(13))
    );
}

mod durability;

mod frame;

mod absence_frame;
