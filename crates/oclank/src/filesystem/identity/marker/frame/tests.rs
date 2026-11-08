use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{fixture_local_opens, fixture_local_queries};
use crate::filesystem::identity::{DirectoryIdentity, IdentityError, VerificationError};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn absent(scratch: &Scratch, depth: usize) -> Result<GitMarker, MarkerError> {
    fs::create_dir(scratch.join("tree"))?;
    symlink("tree", scratch.join("alias"))?;
    let mut parent = DirectoryIdentity::open(&scratch.join("alias"))?;
    for _ in 0..depth {
        fs::create_dir(Path::new(parent.recorded_path()).join("d"))?;
        parent = parent.open_child(OsStr::new("d"))?;
    }
    GitMarker::open(&parent)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn marker_frame_counts_one_complete_original_absence_graph() {
    for depth in [0, 3, 9] {
        let scratch = Scratch::created("marker-frame-count");
        let mut marker = absent(&scratch, depth).unwrap();
        let GitMarker::Absent(parent) = &marker else {
            panic!("expected original absence")
        };
        let mut n = 0;
        let mut next = Some(parent.native.as_ref());
        while let Some(node) = next {
            n += 1;
            next = node.original_anchor();
        }
        assert_eq!(n, depth + 1);
        for _ in 0..2 {
            let seen = Cell::new(0);
            let count = OpenCountScope::start().unwrap();
            marker
                .recheck_controlled(VerificationControl::with_query_hook(
                    deadline(),
                    &CancellationToken::new(),
                    &|| seen.set(seen.get() + 1),
                ))
                .unwrap();
            let count = count.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                u64::try_from(2 * fixture_local_opens() * n).unwrap()
            );
            assert_eq!(count.entries, 0);
            assert_eq!(seen.get(), 2 * fixture_local_queries() * n + 1);
            let count = OpenCountScope::start().unwrap();
            marker.recheck().unwrap();
            let count = count.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                u64::try_from(2 * fixture_local_opens() * n).unwrap()
            );
            assert_eq!(count.entries, 0);
        }
        assert!(matches!(marker, GitMarker::Absent(_)));
    }
}

#[test]
fn marker_frame_controls_every_query_including_missing_lookup_and_preempted_zero_io() {
    let scratch = Scratch::created("marker-frame-controls");
    let mut marker = absent(&scratch, 0).unwrap();
    for stop in 1..=(2 * fixture_local_queries() + 1) {
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let error = marker
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == stop {
                        cancel.cancel();
                    }
                },
            ))
            .unwrap_err();
        assert!(matches!(
            error,
            MarkerError::Identity(IdentityError::Verification(VerificationError::Cancelled))
        ));
        assert_eq!(seen.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert!(matches!(
        marker.recheck_controlled(VerificationControl::bounded(deadline(), &cancel)),
        Err(MarkerError::Identity(IdentityError::Verification(
            VerificationError::Cancelled
        )))
    ));
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn marker_frame_closes_original_alias_after_absence_but_accepts_unrelated_child() {
    for change in [true, false] {
        let scratch = Scratch::created("marker-frame-close");
        let mut marker = absent(&scratch, 0).unwrap();
        let seen = Cell::new(0);
        let fired = Cell::new(false);
        let result = marker.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                seen.set(seen.get() + 1);
                if seen.get() != (fixture_local_queries() + 1) {
                    return;
                }
                if change {
                    fs::remove_file(scratch.join("alias")).unwrap();
                    fs::create_dir(scratch.join("alias")).unwrap();
                } else {
                    fs::write(scratch.join("tree/unrelated"), b"ordinary contents").unwrap();
                }
                fired.set(true);
            },
        ));
        assert!(fired.get());
        if change {
            assert!(matches!(result, Err(MarkerError::Identity(_))));
        } else {
            result.unwrap();
            assert_eq!(seen.get(), (2 * fixture_local_queries() + 1));
        }
    }
}

#[test]
fn marker_frame_refuses_every_found_kind_after_immediate_controls_without_reclassification() {
    for kind in ["file", "directory", "link", "dangling"] {
        let scratch = Scratch::created("marker-frame-appearance");
        let mut marker = absent(&scratch, 0).unwrap();
        let path = scratch.join("tree/.git");
        match kind {
            "file" => fs::write(&path, b"gitdir: ..").unwrap(),
            "directory" => fs::create_dir(&path).unwrap(),
            "link" => symlink(".", &path).unwrap(),
            _ => symlink("missing", &path).unwrap(),
        }
        assert!(matches!(marker.recheck(), Err(MarkerError::Appeared)));
        assert!(matches!(marker, GitMarker::Absent(_)));
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let error = marker
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == (fixture_local_queries() + 1) {
                        cancel.cancel();
                    }
                },
            ))
            .unwrap_err();
        assert!(matches!(
            error,
            MarkerError::Identity(IdentityError::Verification(VerificationError::Cancelled))
        ));
        assert_eq!(seen.get(), (fixture_local_queries() + 1));
    }
}

#[test]
fn marker_frame_keeps_native_lookup_error_before_simultaneous_late_cancel() {
    let scratch = Scratch::created("marker-frame-native-first");
    let mut marker = absent(&scratch, 0).unwrap();
    let path = scratch.join("tree");
    let permissions = fs::metadata(&path).unwrap().permissions();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o0)).unwrap();
    let probe = fs::symlink_metadata(path.join(".git"));
    fs::set_permissions(&path, permissions.clone()).unwrap();
    let denied = probe
        .as_ref()
        .is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied);
    assert!(denied || matches!(probe, Err(error) if error.kind() == io::ErrorKind::NotFound));
    let cancel = CancellationToken::new();
    let seen = Cell::new(0);
    let result = marker.recheck_controlled(VerificationControl::with_query_hook(
        deadline(),
        &cancel,
        &|| {
            seen.set(seen.get() + 1);
            if seen.get() == (fixture_local_queries()) {
                fs::set_permissions(&path, fs::Permissions::from_mode(0o0)).unwrap();
            }
            if seen.get() == (fixture_local_queries() + 1) {
                cancel.cancel();
            }
        },
    ));
    fs::set_permissions(path, permissions).unwrap();
    if denied {
        assert!(
            matches!(result, Err(MarkerError::Io(error)) if error.kind()==io::ErrorKind::PermissionDenied)
        );
    } else {
        assert!(matches!(
            result,
            Err(MarkerError::Identity(IdentityError::Verification(
                VerificationError::Cancelled
            )))
        ));
    }
    assert_eq!(seen.get(), (fixture_local_queries() + 1));
}

#[test]
fn marker_frame_keeps_original_deadline_at_lookup_and_complete_closing() {
    for stop in [
        (fixture_local_queries() + 1),
        (2 * fixture_local_queries() + 1),
    ] {
        let scratch = Scratch::created("marker-frame-deadline");
        let mut marker = absent(&scratch, 0).unwrap();
        let end = Instant::now() + Duration::from_secs(1);
        let seen = Cell::new(0);
        let error = marker
            .recheck_controlled(VerificationControl::with_query_hook(
                end,
                &CancellationToken::new(),
                &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == stop {
                        std::thread::sleep(end.saturating_duration_since(Instant::now()));
                    }
                },
            ))
            .unwrap_err();
        assert!(matches!(
            error,
            MarkerError::Identity(IdentityError::Verification(VerificationError::TimedOut))
        ));
        assert_eq!(seen.get(), stop);
    }
}

#[test]
fn marker_frame_forwards_actual_controls_to_original_ordinary_and_linked_owners() {
    let scratch = Scratch::created("marker-frame-delegation");
    let main = scratch.join("main");
    let branch = scratch.join("branch");
    let private = main.join(".git/worktrees/branch");
    fs::create_dir_all(main.join(".git/objects")).unwrap();
    fs::write(main.join(".git/HEAD"), b"opaque").unwrap();
    fs::write(main.join(".git/config"), b"opaque").unwrap();
    fs::create_dir_all(&private).unwrap();
    fs::create_dir(&branch).unwrap();
    fs::write(
        branch.join(".git"),
        b"gitdir: ../main/.git/worktrees/branch",
    )
    .unwrap();
    fs::write(private.join("commondir"), b"../..").unwrap();
    fs::write(private.join("HEAD"), b"opaque").unwrap();
    fs::write(
        private.join("gitdir"),
        branch.join(".git").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    for path in [&main, &branch] {
        let parent = DirectoryIdentity::open(path).unwrap();
        let mut marker = GitMarker::open(&parent).unwrap();
        marker.recheck().unwrap();
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let error = marker
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &|| {
                    seen.set(seen.get() + 1);
                    cancel.cancel();
                },
            ))
            .unwrap_err();
        assert_eq!(seen.get(), 1);
        match marker {
            GitMarker::Ordinary(_) => assert!(matches!(
                error,
                MarkerError::Ordinary(super::super::super::layout::LayoutError::Identity(
                    IdentityError::Verification(VerificationError::Cancelled)
                ))
            )),
            GitMarker::Linked(_) => assert!(matches!(
                error,
                MarkerError::Linked(super::super::super::linked::LinkedError::Identity(
                    IdentityError::Verification(VerificationError::Cancelled)
                ))
            )),
            GitMarker::Absent(_) => panic!("expected selected layout"),
        }
    }
}
