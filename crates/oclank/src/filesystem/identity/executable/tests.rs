use super::*;
use crate::fixture::Scratch;
use rustix::fs::{Mode, OFlags};
use std::cell::{Cell, RefCell};
use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn metadata(path: &Path) -> OwnedFd {
    rustix::fs::openat(
        rustix::fs::CWD,
        path,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap()
}

fn fixture() -> (Scratch, OwnedFd) {
    let fixture = Scratch::created("executable-metadata");
    fs::write(fixture.join("file"), b"fixture").unwrap();
    fs::set_permissions(fixture.join("file"), fs::Permissions::from_mode(0o700)).unwrap();
    let fd = metadata(&fixture.join("file"));
    (fixture, fd)
}

#[test]
fn executable_metadata_checks_held_effective_access_without_content_or_private_file_floors() {
    let (fixture, fd) = fixture();
    for mode in [0o100, 0o700, 0o755, 0o4755, 0o2755] {
        fs::set_permissions(fixture.join("file"), fs::Permissions::from_mode(mode)).unwrap();
        let observed =
            ExecutableMetadata::observe(&fd, deadline(), &CancellationToken::new()).unwrap();
        let native = rustix::fs::fstat(&fd).unwrap();
        assert_eq!(observed.mode(), native.st_mode);
        assert_eq!(observed.owner_uid(), native.st_uid);
        assert_eq!(observed.owner_gid(), native.st_gid);
        assert!(observed.single_link());
        observed
            .recheck(&fd, deadline(), &CancellationToken::new())
            .unwrap();
        assert!(
            rustix::fs::fcntl_getfl(&fd)
                .unwrap()
                .contains(OFlags::PATH | OFlags::NOFOLLOW)
        );
    }
    let single = ExecutableMetadata::observe(&fd, deadline(), &CancellationToken::new()).unwrap();
    fs::hard_link(fixture.join("file"), fixture.join("alias")).unwrap();
    assert!(matches!(
        single.recheck(&fd, deadline(), &CancellationToken::new()),
        Err(ExecutableMetadataError::Changed)
    ));
    let linked = ExecutableMetadata::observe(&fd, deadline(), &CancellationToken::new()).unwrap();
    assert!(!linked.single_link());
}

#[test]
fn executable_metadata_refuses_native_access_denials_instead_of_guessing_from_a_name() {
    let (fixture, fd) = fixture();
    for mode in [0o000, 0o400, 0o600] {
        fs::set_permissions(fixture.join("file"), fs::Permissions::from_mode(mode)).unwrap();
        assert!(matches!(
            ExecutableMetadata::observe(&fd, deadline(), &CancellationToken::new()),
            Err(ExecutableMetadataError::Io(io::ErrorKind::PermissionDenied))
        ));
    }
}

#[test]
fn executable_metadata_refuses_nonregular_metadata_before_access_or_body_open() {
    let (fixture, _fd) = fixture();
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        fixture.join("fifo"),
        Mode::RUSR | Mode::WUSR,
    )
    .unwrap();
    std::os::unix::fs::symlink("file", fixture.join("alias")).unwrap();
    for path in [
        fixture.as_ref().to_owned(),
        fixture.join("fifo"),
        fixture.join("alias"),
    ] {
        let fd = metadata(&path);
        assert!(matches!(
            ExecutableMetadata::observe(&fd, deadline(), &CancellationToken::new()),
            Err(ExecutableMetadataError::WrongKind)
        ));
        assert!(matches!(
            observe_metadata(
                || Ok(rustix::fs::fstat(&fd).unwrap()),
                || panic!("wrong kind reached access query"),
                || Ok(()),
            ),
            Err(ExecutableMetadataError::WrongKind)
        ));
    }
}

#[test]
fn executable_metadata_stamps_preserve_identity_owner_links_mode_size_and_full_times() {
    let (_fixture, fd) = fixture();
    let before = ExecutableMetadata {
        metadata: rustix::fs::fstat(&fd).unwrap(),
    };
    for field in 0..11 {
        let mut changed = rustix::fs::fstat(&fd).unwrap();
        match field {
            0 => changed.st_dev ^= 1,
            1 => changed.st_ino ^= 1,
            2 => changed.st_mode ^= 0o100,
            3 => changed.st_uid ^= 1,
            4 => changed.st_gid ^= 1,
            5 => changed.st_nlink ^= 1,
            6 => changed.st_size += 1,
            7 => changed.st_mtime ^= 1,
            8 => changed.st_mtime_nsec ^= 1,
            9 => changed.st_ctime ^= 1,
            10 => changed.st_ctime_nsec ^= 1,
            _ => unreachable!(),
        }
        assert!(before != ExecutableMetadata { metadata: changed });
    }
    let mut atime = rustix::fs::fstat(&fd).unwrap();
    atime.st_atime ^= 1;
    atime.st_atime_nsec ^= 1;
    assert!(before == ExecutableMetadata { metadata: atime });
    let mut distinct = rustix::fs::fstat(&fd).unwrap();
    distinct.st_uid = 17;
    distinct.st_gid = 23;
    let distinct = ExecutableMetadata { metadata: distinct };
    assert_eq!(distinct.owner_uid(), 17);
    assert_eq!(distinct.owner_gid(), 23);
}

#[test]
fn executable_metadata_rechecks_do_not_adopt_mode_changes_or_same_byte_replacements() {
    let (fixture, fd) = fixture();
    let original = ExecutableMetadata::observe(&fd, deadline(), &CancellationToken::new()).unwrap();
    fs::set_permissions(fixture.join("file"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        original.recheck(&fd, deadline(), &CancellationToken::new()),
        Err(ExecutableMetadataError::Changed)
    ));
    let observed = ExecutableMetadata::observe(&fd, deadline(), &CancellationToken::new()).unwrap();
    fs::write(fixture.join("replacement"), b"fixture").unwrap();
    fs::set_permissions(
        fixture.join("replacement"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    fs::rename(fixture.join("replacement"), fixture.join("file")).unwrap();
    let replacement = metadata(&fixture.join("file"));
    assert!(matches!(
        observed.recheck(&replacement, deadline(), &CancellationToken::new()),
        Err(ExecutableMetadataError::Changed)
    ));
    assert!(matches!(
        observed.recheck(&fd, deadline(), &CancellationToken::new()),
        Err(ExecutableMetadataError::Changed)
    ));
    assert!(
        !ExecutableMetadata::observe(&fd, deadline(), &CancellationToken::new())
            .unwrap()
            .single_link()
    );
}

#[test]
fn executable_metadata_brackets_access_with_original_metadata_and_propagates_query_failures() {
    let (_fixture, fd) = fixture();
    let trace = RefCell::new(Vec::new());
    observe_metadata(
        || {
            trace.borrow_mut().push("metadata");
            Ok(rustix::fs::fstat(&fd).unwrap())
        },
        || {
            trace.borrow_mut().push("access");
            Ok(())
        },
        || {
            trace.borrow_mut().push("checkpoint");
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(
        trace.borrow().as_slice(),
        [
            "checkpoint",
            "metadata",
            "checkpoint",
            "access",
            "checkpoint",
            "metadata",
            "checkpoint"
        ]
    );
    let reads = Cell::new(0);
    let result = observe_metadata(
        || {
            reads.set(reads.get() + 1);
            let mut native = rustix::fs::fstat(&fd).unwrap();
            if reads.get() == 2 {
                native.st_mode ^= 0o100;
            }
            Ok(native)
        },
        || Ok(()),
        || Ok(()),
    );
    assert!(matches!(result, Err(ExecutableMetadataError::Changed)));
    for failed_read in [1, 2] {
        let reads = Cell::new(0);
        let result = observe_metadata(
            || {
                reads.set(reads.get() + 1);
                if reads.get() == failed_read {
                    Err(ExecutableMetadataError::Io(io::ErrorKind::Unsupported))
                } else {
                    Ok(rustix::fs::fstat(&fd).unwrap())
                }
            },
            || Ok(()),
            || Ok(()),
        );
        assert!(matches!(
            result,
            Err(ExecutableMetadataError::Io(io::ErrorKind::Unsupported))
        ));
    }
    assert!(matches!(
        observe_metadata(
            || Ok(rustix::fs::fstat(&fd).unwrap()),
            || Err(ExecutableMetadataError::Io(io::ErrorKind::PermissionDenied)),
            || Ok(()),
        ),
        Err(ExecutableMetadataError::Io(io::ErrorKind::PermissionDenied))
    ));
}

#[test]
fn executable_metadata_withholds_results_at_cancellation_and_deadline_boundaries() {
    let (_fixture, fd) = fixture();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        ExecutableMetadata::observe(&fd, deadline(), &cancel),
        Err(ExecutableMetadataError::Cancelled)
    ));
    assert!(matches!(
        ExecutableMetadata::observe(&fd, Instant::now(), &CancellationToken::new()),
        Err(ExecutableMetadataError::TimedOut)
    ));
    for failure in [
        ExecutableMetadataError::Cancelled,
        ExecutableMetadataError::TimedOut,
    ] {
        for fail_at in 1..=4 {
            let checks = Cell::new(0);
            let result = observe_metadata(
                || Ok(rustix::fs::fstat(&fd).unwrap()),
                || Ok(()),
                || {
                    checks.set(checks.get() + 1);
                    if checks.get() == fail_at {
                        Err(failure)
                    } else {
                        Ok(())
                    }
                },
            );
            assert!(matches!(result, Err(error) if error == failure));
        }
    }
}

#[test]
fn executable_metadata_errors_preserve_only_native_kinds_and_fixed_causes() {
    let marker = "canary-source-password";
    let error = ExecutableMetadataError::from(io::Error::other(marker));
    assert_eq!(error, ExecutableMetadataError::Io(io::ErrorKind::Other));
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(!text.contains(marker));
        assert!(!text.contains("canary"));
    }
    assert!(std::error::Error::source(&error).is_none());
}

#[test]
fn executable_metadata_access_requests_use_the_exact_held_descriptor_and_effective_ids() {
    let (_fixture, fd) = fixture();
    let result = execute_access(&fd, |actual, path, access, flags| {
        assert_eq!(actual, fd.as_raw_fd());
        assert_eq!(path, c"");
        assert_eq!(access, AccessFlags::X_OK);
        assert_eq!(flags, AtFlags::AT_EMPTY_PATH | AtFlags::AT_EACCESS);
        Err(nix::errno::Errno::EACCES)
    });
    assert_eq!(
        result,
        Err(ExecutableMetadataError::Io(io::ErrorKind::PermissionDenied))
    );
}
