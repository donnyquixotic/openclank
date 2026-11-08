use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::metadata::MetadataError;
use crate::filesystem::identity::native::{fixture_local_opens, fixture_local_queries};
use crate::filesystem::identity::{DirectoryIdentity, IdentityError, VerificationError};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn fixture(
    scratch: &Scratch,
    depth: usize,
) -> Result<(LocatorFile, BacklinkTarget), BacklinkError> {
    fs::create_dir(scratch.join("tree"))?;
    symlink("tree", scratch.join("parent-alias"))?;
    let mut parent = DirectoryIdentity::open(&scratch.join("parent-alias"))?;
    for _ in 0..depth {
        fs::create_dir(Path::new(parent.recorded_path()).join("d"))?;
        parent = parent.open_child(OsStr::new("d"))?;
    }
    let path = Path::new(parent.recorded_path()).join(".git");
    fs::write(&path, b"original opaque locator")?;
    symlink(path, scratch.join("target-alias"))?;
    let locator = LocatorFile::open(&parent, LocatorKind::Worktree)?;
    let target = BacklinkTarget::open(&locator, &scratch.join("target-alias"))?;
    Ok((locator, target))
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn is_cancelled(error: &BacklinkError) -> bool {
    matches!(
        error,
        BacklinkError::Identity(IdentityError::Verification(VerificationError::Cancelled))
            | BacklinkError::Metadata(MetadataError::Identity(IdentityError::Verification(
                VerificationError::Cancelled
            )))
    )
}

#[test]
fn backlink_frame_counts_original_parent_graph_and_keeps_locator_body_opaque() {
    for depth in [0, 3, 9] {
        let scratch = Scratch::created("backlink-frame-count");
        let (locator, target) = fixture(&scratch, depth).unwrap();
        let mut n = 0;
        let mut next = Some(locator.metadata.parent.native.as_ref());
        while let Some(node) = next {
            n += 1;
            next = node.original_anchor();
        }
        assert_eq!(n, depth + 1);
        for _ in 0..2 {
            let seen = Cell::new(0);
            let count = OpenCountScope::start().unwrap();
            target
                .recheck_controlled(
                    &locator,
                    VerificationControl::with_query_hook(
                        deadline(),
                        &CancellationToken::new(),
                        &|| seen.set(seen.get() + 1),
                    ),
                )
                .unwrap();
            let count = count.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                u64::try_from(2 * fixture_local_opens() * n).unwrap()
            );
            assert_eq!(count.entries, 4);
            assert_eq!(seen.get(), 2 * fixture_local_queries() * n + 20);
            let count = OpenCountScope::start().unwrap();
            target.recheck(&locator).unwrap();
            let count = count.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                u64::try_from(2 * fixture_local_opens() * n).unwrap()
            );
            assert_eq!(count.entries, 4);
        }
        fs::write(
            Path::new(locator.metadata.parent.recorded_path()).join(".git"),
            vec![0xff; 16_384],
        )
        .unwrap();
        target.recheck(&locator).unwrap();
    }
}

#[test]
fn backlink_frame_controls_every_query_and_invalid_or_preempted_input_has_no_io() {
    let scratch = Scratch::created("backlink-frame-controls");
    let (mut locator, target) = fixture(&scratch, 0).unwrap();
    for stop in 1..=(2 * fixture_local_queries() + 20) {
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let error = target
            .recheck_controlled(
                &locator,
                VerificationControl::with_query_hook(deadline(), &cancel, &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == stop {
                        cancel.cancel();
                    }
                }),
            )
            .unwrap_err();
        assert!(is_cancelled(&error), "query{stop}: {error}");
        assert_eq!(seen.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert!(is_cancelled(
        &target
            .recheck_controlled(&locator, VerificationControl::bounded(deadline(), &cancel))
            .unwrap_err()
    ));
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    for wrong_name in [false, true] {
        locator.kind = if wrong_name {
            LocatorKind::Worktree
        } else {
            LocatorKind::Backlink
        };
        locator.metadata.name = if wrong_name { "gitdir" } else { ".git" };
        let count = OpenCountScope::start().unwrap();
        assert!(matches!(
            target.recheck(&locator),
            Err(BacklinkError::InvalidTarget)
        ));
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    }
}

#[test]
fn backlink_frame_closes_original_parent_alias_and_named_object_after_local_work() {
    for stop in [
        (fixture_local_queries() + 7),
        (fixture_local_queries() + 11),
        (fixture_local_queries() + 20),
    ] {
        let scratch = Scratch::created("backlink-frame-close");
        let (locator, target) = fixture(&scratch, 0).unwrap();
        let seen = Cell::new(0);
        let fired = Cell::new(false);
        let result = target.recheck_controlled(
            &locator,
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                seen.set(seen.get() + 1);
                if seen.get() != stop {
                    return;
                }
                if stop == (fixture_local_queries() + 20) {
                    fs::remove_file(scratch.join("parent-alias")).unwrap();
                    fs::create_dir(scratch.join("parent-alias")).unwrap();
                } else {
                    let path = Path::new(locator.metadata.parent.recorded_path()).join(".git");
                    fs::rename(&path, scratch.join("old")).unwrap();
                    fs::write(path, locator.bytes()).unwrap();
                }
                fired.set(true);
            }),
        );
        assert!(fired.get());
        if stop == (fixture_local_queries() + 20) {
            assert!(matches!(result, Err(BacklinkError::Identity(_))));
        } else {
            assert!(matches!(result, Err(BacklinkError::Changed)));
        }
    }
}

#[test]
fn backlink_frame_retains_target_object_and_exact_canonical_slot() {
    for change in ["hardlink", "object", "locator"] {
        let scratch = Scratch::created("backlink-frame-object");
        let (mut locator, target) = fixture(&scratch, 0).unwrap();
        let path = Path::new(locator.metadata.parent.recorded_path()).join(".git");
        if change == "hardlink" {
            fs::hard_link(&path, scratch.join("other-slot")).unwrap();
            fs::remove_file(scratch.join("target-alias")).unwrap();
            symlink(scratch.join("other-slot"), scratch.join("target-alias")).unwrap();
        } else {
            fs::rename(&path, scratch.join("old")).unwrap();
            fs::write(path, locator.bytes()).unwrap();
            if change == "object" {
                locator =
                    LocatorFile::open(&locator.metadata.parent, LocatorKind::Worktree).unwrap();
            } else {
                fs::remove_file(scratch.join("target-alias")).unwrap();
                symlink(scratch.join("old"), scratch.join("target-alias")).unwrap();
            }
        }
        assert!(target.recheck(&locator).is_err(), "{change}");
    }
}

#[test]
fn backlink_frame_preserves_actual_native_error_seams_before_late_cancel() {
    for (remove, stop) in [
        ("locator", (fixture_local_queries() + 1)),
        ("target", (fixture_local_queries() + 5)),
    ] {
        let scratch = Scratch::created("backlink-frame-native-first");
        let (locator, target) = fixture(&scratch, 0).unwrap();
        let path = if remove == "locator" {
            Path::new(locator.metadata.parent.recorded_path()).join(".git")
        } else {
            scratch.join("target-alias")
        };
        fs::remove_file(path).unwrap();
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let error = target
            .recheck_controlled(
                &locator,
                VerificationControl::with_query_hook(deadline(), &cancel, &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == stop {
                        cancel.cancel();
                    }
                }),
            )
            .unwrap_err();
        let error = match (remove, error) {
            ("locator", BacklinkError::Metadata(MetadataError::Io(error)))
            | ("target", BacklinkError::Io(error)) => error,
            (_, error) => panic!("unexpected native failure: {error}"),
        };
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(seen.get(), stop);
    }
}

#[test]
fn backlink_frame_keeps_original_deadline_at_alias_open_and_complete_closing() {
    for stop in [
        (fixture_local_queries() + 5),
        (2 * fixture_local_queries() + 20),
    ] {
        let scratch = Scratch::created("backlink-frame-deadline");
        let (locator, target) = fixture(&scratch, 0).unwrap();
        let end = Instant::now() + Duration::from_secs(1);
        let seen = Cell::new(0);
        let error = target
            .recheck_controlled(
                &locator,
                VerificationControl::with_query_hook(end, &CancellationToken::new(), &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == stop {
                        std::thread::sleep(end.saturating_duration_since(Instant::now()));
                    }
                }),
            )
            .unwrap_err();
        assert!(matches!(
            error,
            BacklinkError::Identity(IdentityError::Verification(VerificationError::TimedOut))
                | BacklinkError::Metadata(MetadataError::Identity(IdentityError::Verification(
                    VerificationError::TimedOut
                )))
        ));
        assert_eq!(seen.get(), stop);
    }
}
