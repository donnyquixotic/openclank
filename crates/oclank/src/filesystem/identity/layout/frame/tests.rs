use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::metadata::{MetadataError, MetadataFile};
use crate::filesystem::identity::native::{fixture_local_opens, fixture_local_queries};
use crate::filesystem::identity::{DirectoryIdentity, IdentityError, VerificationError};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn layout(scratch: &Scratch, depth: usize) -> Result<CommonGitLayout, LayoutError> {
    fs::create_dir(scratch.join("tree"))?;
    symlink("tree", scratch.join("alias"))?;
    let mut root = DirectoryIdentity::open(&scratch.join("alias"))?;
    for _ in 0..depth {
        fs::create_dir(Path::new(root.recorded_path()).join("d"))?;
        root = root.open_child(OsStr::new("d"))?;
    }
    let path = Path::new(root.recorded_path());
    fs::create_dir_all(path.join(".git/objects"))?;
    fs::write(path.join(".git/HEAD"), vec![0xff; 16_384])?;
    fs::write(path.join(".git/config"), vec![0xff; 16_384])?;
    CommonGitLayout::open(&root)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn inventory(layout: &CommonGitLayout) -> usize {
    let mut nodes = HashSet::new();
    for root in [
        &layout.repository.native,
        &layout.git.native,
        &layout.objects.native,
    ] {
        let mut next = Some(root.as_ref());
        while let Some(node) = next {
            nodes.insert(std::ptr::from_ref(node));
            next = node.original_anchor();
        }
    }
    nodes.len()
}

fn is_cancelled(error: &LayoutError) -> bool {
    matches!(
        error,
        LayoutError::Identity(IdentityError::Verification(VerificationError::Cancelled))
            | LayoutError::Metadata(MetadataError::Identity(IdentityError::Verification(
                VerificationError::Cancelled
            )))
    )
}

#[test]
fn common_frame_checks_one_complete_original_union_without_reading_marker_bodies() {
    for depth in [0, 3, 9] {
        let scratch = Scratch::created("common-frame-count");
        let layout = layout(&scratch, depth).unwrap();
        let n = inventory(&layout);
        assert_eq!(n, depth + 3);
        for _ in 0..2 {
            let queries = Cell::new(0);
            let count = OpenCountScope::start().unwrap();
            layout
                .recheck_controlled(VerificationControl::with_query_hook(
                    deadline(),
                    &CancellationToken::new(),
                    &|| queries.set(queries.get() + 1),
                ))
                .unwrap();
            let count = count.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                u64::try_from(2 * fixture_local_opens() * n).unwrap()
            );
            assert_eq!(count.entries, 2);
            assert_eq!(queries.get(), 2 * fixture_local_queries() * n + 9);
            let count = OpenCountScope::start().unwrap();
            layout.recheck().unwrap();
            let count = count.finish_counts().unwrap();
            assert_eq!(
                count.directories,
                u64::try_from(2 * fixture_local_opens() * n).unwrap()
            );
            assert_eq!(count.entries, 2);
        }
        for name in ["HEAD", "config"] {
            fs::write(
                Path::new(layout.git.recorded_path()).join(name),
                b"same object, different body",
            )
            .unwrap();
        }
        layout.recheck().unwrap();
    }
}

#[test]
fn common_frame_controls_every_actual_query_and_preempted_checks_have_no_io() {
    let scratch = Scratch::created("common-frame-controls");
    let layout = layout(&scratch, 0).unwrap();
    for stop in 1..=(6 * fixture_local_queries() + 9) {
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let error = layout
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
        assert!(is_cancelled(&error), "query{stop}: {error}");
        assert_eq!(seen.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let count = OpenCountScope::start().unwrap();
    assert!(
        layout
            .recheck_controlled(VerificationControl::bounded(deadline(), &cancel))
            .is_err()
    );
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn common_frame_closes_original_alias_and_objects_but_accepts_unrelated_child_changes() {
    for change in ["alias", "objects", "unrelated"] {
        let scratch = Scratch::created("common-frame-close");
        let layout = layout(&scratch, 0).unwrap();
        let objects = Path::new(layout.objects.recorded_path());
        let seen = Cell::new(0);
        let fired = Cell::new(false);
        let result = layout.recheck_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                seen.set(seen.get() + 1);
                if seen.get() != (3 * fixture_local_queries() + 9) {
                    return;
                }
                match change {
                    "alias" => {
                        fs::remove_file(scratch.join("alias")).unwrap();
                        fs::create_dir(scratch.join("alias")).unwrap();
                    }
                    "objects" => {
                        fs::rename(objects, objects.with_file_name("old")).unwrap();
                        fs::create_dir(objects).unwrap();
                    }
                    _ => fs::write(objects.join("unrelated"), b"ordinary directory contents")
                        .unwrap(),
                }
                fired.set(true);
            },
        ));
        assert!(fired.get());
        if change == "unrelated" {
            result.unwrap();
            assert_eq!(seen.get(), (6 * fixture_local_queries() + 9));
        } else {
            assert!(matches!(result, Err(LayoutError::Identity(_))));
        }
    }
}

#[test]
fn common_frame_refuses_each_commondir_kind_and_observes_controls_after_found_result() {
    for kind in ["file", "directory", "link", "dangling"] {
        let scratch = Scratch::created("common-frame-absence");
        let layout = layout(&scratch, 0).unwrap();
        let path = Path::new(layout.git.recorded_path()).join("commondir");
        match kind {
            "file" => fs::write(&path, b"../other").unwrap(),
            "directory" => fs::create_dir(&path).unwrap(),
            "link" => symlink(".", &path).unwrap(),
            _ => symlink("missing", &path).unwrap(),
        }
        assert!(matches!(layout.recheck(), Err(LayoutError::Unsupported)));
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let error = layout
            .recheck_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == (3 * fixture_local_queries() + 9) {
                        cancel.cancel();
                    }
                },
            ))
            .unwrap_err();
        assert!(is_cancelled(&error));
        assert_eq!(seen.get(), (3 * fixture_local_queries() + 9));
    }
}

#[test]
fn common_frame_requires_exact_original_marker_parent_and_role_before_native_io() {
    for field in ["HEAD", "config"] {
        for wrong_parent in [false, true] {
            let scratch = Scratch::created("common-frame-marker-role");
            let mut layout = layout(&scratch, 0).unwrap();
            let kind = match (field, wrong_parent) {
                ("HEAD", true) | ("config", false) => MetadataKind::Head,
                _ => MetadataKind::Config,
            };
            let parent = if wrong_parent {
                DirectoryIdentity::open(Path::new(layout.git.recorded_path())).unwrap()
            } else {
                Arc::clone(&layout.git)
            };
            let marker = MetadataFile::open(&parent, kind).unwrap();
            if field == "HEAD" {
                layout.head = marker;
            } else {
                layout.config = marker;
            }
            let count = OpenCountScope::start().unwrap();
            assert!(matches!(
                layout.recheck(),
                Err(LayoutError::Metadata(MetadataError::Changed))
            ));
            assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
        }
    }
}

#[test]
fn common_frame_preserves_marker_native_failure_before_simultaneous_late_cancel() {
    for (name, stop) in [
        ("HEAD", (3 * fixture_local_queries() + 1)),
        ("config", (3 * fixture_local_queries() + 5)),
    ] {
        let scratch = Scratch::created("common-frame-native-first");
        let layout = layout(&scratch, 0).unwrap();
        fs::remove_file(Path::new(layout.git.recorded_path()).join(name)).unwrap();
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let error = layout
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
        assert!(
            matches!(error, LayoutError::Metadata(MetadataError::Io(error)) if error.kind()==io::ErrorKind::NotFound)
        );
        assert_eq!(seen.get(), stop);
    }
}

#[test]
fn common_frame_keeps_original_deadline_at_named_open_and_final_complete_closing() {
    for stop in [
        (3 * fixture_local_queries() + 1),
        (6 * fixture_local_queries() + 9),
    ] {
        let scratch = Scratch::created("common-frame-deadline");
        let layout = layout(&scratch, 0).unwrap();
        let end = Instant::now() + Duration::from_secs(1);
        let seen = Cell::new(0);
        let error = layout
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
            LayoutError::Identity(IdentityError::Verification(VerificationError::TimedOut))
                | LayoutError::Metadata(MetadataError::Identity(IdentityError::Verification(
                    VerificationError::TimedOut
                )))
        ));
        assert_eq!(seen.get(), stop);
    }
}
