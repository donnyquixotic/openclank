use super::*;
use crate::fixture::Scratch;
use rustix::fs::{Mode, OFlags};
use std::cell::{Cell, RefCell};
use std::fs;
use std::os::fd::OwnedFd;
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
    let fixture = Scratch::created("symlink-metadata");
    std::os::unix::fs::symlink("../target", fixture.join("alias")).unwrap();
    let fd = metadata(&fixture.join("alias"));
    (fixture, fd)
}

#[test]
fn symlink_metadata_retains_original_native_target_bytes_without_resolving_them() {
    let fixture = Scratch::created("symlink-target-bytes");
    for (index, target) in [
        OsString::from("../a/./b"),
        OsString::from("/opt/a b"),
        OsString::from_vec(b"a/\xff".to_vec()),
        OsString::from("alias-3"),
    ]
    .into_iter()
    .enumerate()
    {
        let path = fixture.join(format!("alias-{index}"));
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let fd = metadata(&path);
        let observed =
            SymlinkMetadata::observe(&fd, deadline(), &CancellationToken::new()).unwrap();
        assert_eq!(observed.target(), target);
        assert_eq!(observed.owner_uid(), rustix::fs::fstat(&fd).unwrap().st_uid);
        observed
            .recheck(&fd, deadline(), &CancellationToken::new())
            .unwrap();
        assert!(
            rustix::fs::fcntl_getfl(&fd)
                .unwrap()
                .contains(OFlags::PATH | OFlags::NOFOLLOW)
        );
    }
}

#[test]
fn symlink_metadata_refuses_other_kinds_before_reading_a_target() {
    let fixture = Scratch::created("symlink-wrong-kinds");
    fs::write(fixture.join("file"), b"unread-canary").unwrap();
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        fixture.join("fifo"),
        Mode::RUSR | Mode::WUSR,
    )
    .unwrap();
    for path in [
        fixture.as_ref().to_owned(),
        fixture.join("file"),
        fixture.join("fifo"),
    ] {
        let fd = metadata(&path);
        assert!(matches!(
            SymlinkMetadata::observe(&fd, deadline(), &CancellationToken::new()),
            Err(SymlinkMetadataError::WrongKind)
        ));
        assert!(matches!(
            observe_metadata(
                || Ok(rustix::fs::fstat(&fd).unwrap()),
                || panic!("wrong kind reached target read"),
                || Ok(()),
            ),
            Err(SymlinkMetadataError::WrongKind)
        ));
    }
}

#[test]
fn symlink_metadata_rechecks_original_objects_even_when_replacement_target_bytes_are_equal() {
    let (fixture, fd) = fixture();
    let original = SymlinkMetadata::observe(&fd, deadline(), &CancellationToken::new()).unwrap();
    fs::remove_file(fixture.join("alias")).unwrap();
    std::os::unix::fs::symlink("../target", fixture.join("alias")).unwrap();
    let replacement = metadata(&fixture.join("alias"));
    assert!(matches!(
        original.recheck(&replacement, deadline(), &CancellationToken::new()),
        Err(SymlinkMetadataError::Changed)
    ));
    assert!(matches!(
        original.recheck(&fd, deadline(), &CancellationToken::new()),
        Err(SymlinkMetadataError::Changed)
    ));
    assert_eq!(original.target(), OsStr::new("../target"));
}

#[test]
fn symlink_metadata_keeps_target_equality_and_owner_data_independent_of_other_fields() {
    let (_fixture, fd) = fixture();
    let mut original =
        SymlinkMetadata::observe(&fd, deadline(), &CancellationToken::new()).unwrap();
    original.target = OsString::from("different");
    assert!(matches!(
        original.recheck(&fd, deadline(), &CancellationToken::new()),
        Err(SymlinkMetadataError::Changed)
    ));
    original.metadata.st_uid = 17;
    original.metadata.st_gid = 23;
    assert_eq!(original.owner_uid(), 17);
}

#[test]
fn symlink_metadata_target_reads_refuse_truncation_empty_and_nul_without_lossy_projection() {
    for length in [MAX_IDENTITY_PATH_BYTES, MAX_IDENTITY_PATH_BYTES + 1] {
        let target = vec![b'a'; length];
        let result = read_target(|buffer| {
            let copied = target.len().min(buffer.len());
            buffer[..copied].copy_from_slice(&target[..copied]);
            Ok(copied)
        });
        if length == MAX_IDENTITY_PATH_BYTES {
            assert_eq!(result.unwrap(), OsString::from_vec(target));
        } else {
            assert_eq!(result, Err(SymlinkMetadataError::TooLong));
        }
    }
    for bytes in [b"".as_slice(), b"a\0b"] {
        assert_eq!(
            read_target(|buffer| {
                buffer[..bytes.len()].copy_from_slice(bytes);
                Ok(bytes.len())
            }),
            Err(SymlinkMetadataError::InvalidTarget)
        );
    }
    assert_eq!(
        read_target(|buffer| {
            buffer[0] = 0xff;
            Ok(1)
        })
        .unwrap(),
        OsString::from_vec(vec![0xff])
    );
    assert_eq!(
        read_target(|_| Ok(usize::MAX)),
        Err(SymlinkMetadataError::TooLong)
    );
}

#[test]
fn symlink_metadata_brackets_target_reads_with_unchanged_metadata_and_propagates_failures() {
    let (_fixture, fd) = fixture();
    let trace = RefCell::new(Vec::new());
    observe_metadata(
        || {
            trace.borrow_mut().push("metadata");
            Ok(rustix::fs::fstat(&fd).unwrap())
        },
        || {
            trace.borrow_mut().push("target");
            Ok(OsString::from("../target"))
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
            "target",
            "checkpoint",
            "metadata",
            "checkpoint"
        ]
    );
    let reads = Cell::new(0);
    let changed = observe_metadata(
        || {
            reads.set(reads.get() + 1);
            let mut native = rustix::fs::fstat(&fd).unwrap();
            if reads.get() == 2 {
                native.st_ctime_nsec ^= 1;
            }
            Ok(native)
        },
        || Ok(OsString::from("../target")),
        || Ok(()),
    );
    assert!(matches!(changed, Err(SymlinkMetadataError::Changed)));
    for fail_at in [1, 2] {
        let reads = Cell::new(0);
        let result = observe_metadata(
            || {
                reads.set(reads.get() + 1);
                if reads.get() == fail_at {
                    Err(SymlinkMetadataError::Io(io::ErrorKind::Unsupported))
                } else {
                    Ok(rustix::fs::fstat(&fd).unwrap())
                }
            },
            || Ok(OsString::from("../target")),
            || Ok(()),
        );
        assert!(matches!(
            result,
            Err(SymlinkMetadataError::Io(io::ErrorKind::Unsupported))
        ));
    }
    assert!(matches!(
        observe_metadata(
            || Ok(rustix::fs::fstat(&fd).unwrap()),
            || Err(SymlinkMetadataError::Io(io::ErrorKind::PermissionDenied)),
            || Ok(()),
        ),
        Err(SymlinkMetadataError::Io(io::ErrorKind::PermissionDenied))
    ));
}

#[test]
fn symlink_metadata_withholds_results_at_each_cancellation_and_deadline_boundary() {
    let (_fixture, fd) = fixture();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        SymlinkMetadata::observe(&fd, deadline(), &cancel),
        Err(SymlinkMetadataError::Cancelled)
    ));
    assert!(matches!(
        SymlinkMetadata::observe(&fd, Instant::now(), &CancellationToken::new()),
        Err(SymlinkMetadataError::TimedOut)
    ));
    for failure in [
        SymlinkMetadataError::Cancelled,
        SymlinkMetadataError::TimedOut,
    ] {
        for fail_at in 1..=4 {
            let calls = Cell::new(0);
            let result = observe_metadata(
                || Ok(rustix::fs::fstat(&fd).unwrap()),
                || Ok(OsString::from("../target")),
                || {
                    calls.set(calls.get() + 1);
                    if calls.get() == fail_at {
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
fn symlink_metadata_errors_keep_fixed_causes_without_target_text_or_library_sources() {
    let marker = "canary-target-password";
    let overflow = Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err();
    for error in [
        SymlinkMetadataError::from(overflow),
        SymlinkMetadataError::from(io::Error::other(marker)),
    ] {
        for text in [error.to_string(), format!("{error:?}")] {
            assert!(!text.contains(marker));
            assert!(!text.contains("canary"));
        }
        assert!(std::error::Error::source(&error).is_none());
    }
}

#[test]
fn controlled_symlink_leaf_checks_all_three_queries_and_exact_original_facts() {
    let (_fixture, fd) = fixture();
    let cancel = CancellationToken::new();
    let selected = SymlinkMetadata::observe(&fd, deadline(), &cancel).unwrap();
    let queried = Cell::new(0);
    let hook = || queried.set(queried.get() + 1);
    selected
        .recheck_controlled(
            &fd,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        )
        .unwrap();
    assert_eq!(queried.get(), 3);
    for stop in 1..=3 {
        let cancel = CancellationToken::new();
        let queried = Cell::new(0);
        let hook = || {
            queried.set(queried.get() + 1);
            if queried.get() == stop {
                cancel.cancel();
            }
        };
        assert_eq!(
            selected.recheck_controlled(
                &fd,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook)
            ),
            Err(SymlinkMetadataError::Cancelled)
        );
        assert_eq!(queried.get(), stop);
    }
    for change_target in [false, true] {
        let mut selected = SymlinkMetadata::observe(&fd, deadline(), &cancel).unwrap();
        if change_target {
            selected.target.push("different");
        } else {
            selected.metadata.st_uid ^= 1;
        }
        assert_eq!(
            selected.recheck_controlled(&fd, VerificationControl::unbounded()),
            Err(SymlinkMetadataError::Changed)
        );
    }
}
