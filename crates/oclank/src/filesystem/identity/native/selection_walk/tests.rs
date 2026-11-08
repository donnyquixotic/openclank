use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
    fixture_metadata_enabled,
};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::ffi::OsStr;
use std::fs;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn parent_selection_walk_counts_all_construction_for_actual_increasing_chains() {
    let mut measurements = Vec::new();
    for depth in [4, 8, 16, 32] {
        let fixture = Scratch::created("parent-selection-depth");
        let mut path = fixture.to_path_buf();
        for _ in 0..depth {
            path.push("d");
            fs::create_dir(&path).unwrap();
        }
        fs::create_dir(fixture.join("target")).unwrap();
        let queries = Cell::new(0_u64);
        let hook = || queries.set(queries.get() + 1);
        let cancel = CancellationToken::new();
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let start = NativeDirectory::open_controlled(&path, control).unwrap();
        let target = NativeDirectory::open_controlled(&fixture.join("target"), control).unwrap();
        let setup_queries = queries.get();
        assert_eq!(
            setup_queries,
            12 + 4 * u64::from(fixture_metadata_enabled())
        );
        let edges = u64::try_from(start.canonical_path().ancestors().count() - 1).unwrap();
        for attempt in 0..2 {
            queries.set(0);
            let count = OpenCountScope::start().unwrap();
            let selected = ParentSelectionWalk::start(Arc::clone(&start), &target, control)
                .unwrap()
                .complete()
                .unwrap();
            assert!(
                matches!(selected, ControlFlow::Continue(root) if root.canonical_path() == Path::new("/"))
            );
            let opens = count.finish().unwrap();
            if attempt == 0 {
                measurements.push((edges, queries.get()));
            }
            assert!(
                queries.get() <= (12 * u64::try_from(native_queries()).unwrap() + 64) * edges + 64
            );
            let entry_bound = 8 * 2 + 32;
            let final_bound = 8 * ((edges + 2) + 2 * edges) + 32;
            assert_eq!(
                opens,
                (4 * u64::try_from(native_opens()).unwrap() + 4) * edges
                    + 8 * u64::try_from(native_opens()).unwrap()
            );
            assert!(opens <= entry_bound + final_bound + 8 * edges + 8);
        }
    }
    let first = measurements[1].1 - measurements[0].1;
    let span = measurements[1].0 - measurements[0].0;
    for pair in measurements.windows(2) {
        assert_eq!(
            (pair[1].1 - pair[0].1) * span,
            first * (pair[1].0 - pair[0].0)
        );
    }
}

#[test]
fn parent_selection_walk_preserves_original_child_parent_allocations_without_prefix_rechecks() {
    for depth in [4, 8, 16, 32] {
        let fixture = Scratch::created("parent-selection-child");
        let root = NativeDirectory::open(&fixture).unwrap();
        let mut child = Arc::clone(&root);
        let mut path = fixture.to_path_buf();
        for _ in 0..depth {
            path.push("d");
            fs::create_dir(&path).unwrap();
            child = child.open_child(OsStr::new("d")).unwrap();
        }
        let count = OpenCountScope::start().unwrap();
        let mut walk =
            ParentSelectionWalk::start(child, &root, VerificationControl::unbounded()).unwrap();
        for _ in 0..depth {
            assert!(walk.select_parent().unwrap());
        }
        assert!(walk.reached_target().unwrap());
        let selected = walk.finish().unwrap();
        assert!(Arc::ptr_eq(&selected, &root));
        let opens = count.finish().unwrap();
        let depth = u64::try_from(depth).unwrap();
        assert_eq!(
            opens,
            (7 * u64::try_from(native_opens()).unwrap() + 3) * depth
                + 4 * u64::try_from(native_opens()).unwrap()
        );
        let graph_bound = 8 * ((depth + 1) + depth) + 32;
        assert!(opens <= graph_bound + (8 * ((depth + 1) + 2 * depth) + 32) + 8 * depth + 8);
    }
}

#[test]
fn parent_selection_walk_final_frame_rejects_departed_and_original_target_changes() {
    for child_selected in [false, true] {
        for name in ["a/w", "a", "target"] {
            let fixture = Scratch::created("parent-selection-final");
            fs::create_dir_all(fixture.join("a/w")).unwrap();
            fs::create_dir(fixture.join("target")).unwrap();
            let parent = NativeDirectory::open(&fixture.join("a")).unwrap();
            let start = if child_selected {
                parent.open_child(OsStr::new("w")).unwrap()
            } else {
                NativeDirectory::open(&fixture.join("a/w")).unwrap()
            };
            let target = NativeDirectory::open(&fixture.join("target")).unwrap();
            let mut walk =
                ParentSelectionWalk::start(start, &target, VerificationControl::unbounded())
                    .unwrap();
            assert!(walk.select_parent().unwrap());
            if name == "a/w" {
                fs::rename(fixture.join(name), fixture.join("a/retired")).unwrap();
                fs::create_dir(fixture.join(name)).unwrap();
            }
            assert!(walk.select_parent().unwrap());
            if name != "a/w" {
                fs::rename(fixture.join(name), fixture.join("retired")).unwrap();
                fs::create_dir(fixture.join(name)).unwrap();
            }
            assert!(walk.finish().is_err());
        }
    }
}

#[test]
fn parent_selection_walk_controls_every_capture_and_final_query() {
    let fixture = Scratch::created("parent-selection-controls");
    fs::create_dir(fixture.join("child")).unwrap();
    fs::create_dir(fixture.join("target")).unwrap();
    let start = NativeDirectory::open(&fixture.join("child")).unwrap();
    let target = NativeDirectory::open(&fixture.join("target")).unwrap();
    let edges = start.canonical_path().ancestors().count() - 1;
    let total = (4 * native_queries() + 16 + 2 * usize::from(fixture_metadata_enabled())) * edges
        + 8 * native_queries()
        + 2;
    for stop in 1..=total {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        let result = ParentSelectionWalk::start(
            Arc::clone(&start),
            &target,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        )
        .and_then(ParentSelectionWalk::complete);
        assert!(matches!(
            result,
            Err(IdentityError::Verification(VerificationError::Cancelled))
        ));
        assert_eq!(queries.get(), stop);
    }
}

#[test]
fn parent_selection_walk_keeps_native_error_first_and_final_completion_deadline() {
    let fixture = Scratch::created("parent-selection-errors");
    fs::create_dir(fixture.join("child")).unwrap();
    let start = NativeDirectory::open(&fixture.join("child")).unwrap();
    let target = NativeDirectory::open(&fixture).unwrap();
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut walk = ParentSelectionWalk::start(
        Arc::clone(&start),
        &target,
        VerificationControl::bounded(deadline, &cancel),
    )
    .unwrap();
    assert!(walk.select_parent().unwrap());
    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
    assert!(matches!(
        walk.finish(),
        Err(IdentityError::Verification(VerificationError::TimedOut))
    ));
    fs::remove_dir(fixture.join("child")).unwrap();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == if fixture_metadata_enabled() { 3 } else { 1 } {
            cancel.cancel();
        }
    };
    let count = OpenCountScope::start().unwrap();
    let result = ParentSelectionWalk::start(
        start,
        &target,
        VerificationControl::with_query_hook(
            Instant::now() + Duration::from_secs(10),
            &cancel,
            &hook,
        ),
    );
    assert!(
        matches!(result, Err(IdentityError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound)
    );
    assert_eq!(
        queries.get(),
        if fixture_metadata_enabled() { 3 } else { 1 }
    );
    assert_eq!(
        count.finish().unwrap(),
        u64::from(!fixture_metadata_enabled())
    );
}

#[test]
fn parent_selection_walk_refuses_a_changed_captured_parent_name_before_closing_child() {
    for (mode, expected_queries, expected_opens) in [
        (
            0,
            native_queries() + 6 + 2 * usize::from(fixture_metadata_enabled()),
            native_opens() + 2,
        ),
        (1, native_queries() + 2, native_opens() + 1),
        (2, native_queries() + 4, native_opens() + 1),
    ] {
        let fixture = Scratch::created("parent-selection-relation");
        fs::create_dir_all(fixture.join("a/w")).unwrap();
        fs::create_dir(fixture.join("target")).unwrap();
        let parent = NativeDirectory::open(&fixture.join("a")).unwrap();
        let start = if mode == 0 {
            NativeDirectory::open(&fixture.join("a/w")).unwrap()
        } else {
            parent.open_child(OsStr::new("w")).unwrap()
        };
        let target = NativeDirectory::open(&fixture.join("target")).unwrap();
        let cancel = CancellationToken::new();
        let armed = Cell::new(false);
        let queries = Cell::new(0);
        let hook = || {
            if armed.get() {
                queries.set(queries.get() + 1);
                if queries.get() == native_queries() {
                    fs::rename(fixture.join("a"), fixture.join("retired")).unwrap();
                    if mode == 2 {
                        fs::create_dir(fixture.join("a")).unwrap();
                        fs::rename(fixture.join("retired/w"), fixture.join("a/w")).unwrap();
                    } else {
                        fs::create_dir_all(fixture.join("a/w")).unwrap();
                    }
                }
            }
        };
        let mut walk = ParentSelectionWalk::start(
            start,
            &target,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        )
        .unwrap();
        armed.set(true);
        let count = OpenCountScope::start().unwrap();
        assert!(matches!(walk.select_parent(), Err(IdentityError::Changed)));
        assert_eq!(queries.get(), expected_queries);
        assert_eq!(
            count.finish().unwrap(),
            u64::try_from(expected_opens).unwrap()
        );
    }
}

#[test]
fn parent_selection_walk_final_physical_edges_reopen_current_parent_before_native_closing() {
    for child_selected in [false, true] {
        for changed_object in [false, true] {
            let fixture = Scratch::created("parent-selection-final-relation");
            fs::create_dir_all(fixture.join("a/w")).unwrap();
            fs::create_dir(fixture.join("target")).unwrap();
            let parent = NativeDirectory::open(&fixture.join("a")).unwrap();
            let start = if child_selected {
                parent.open_child(OsStr::new("w")).unwrap()
            } else {
                NativeDirectory::open(&fixture.join("a/w")).unwrap()
            };
            let target = NativeDirectory::open(&fixture.join("target")).unwrap();
            let cancel = CancellationToken::new();
            let armed = Cell::new(false);
            let queries = Cell::new(0);
            let hook = || {
                if armed.get() {
                    queries.set(queries.get() + 1);
                    if queries.get() == 3 * native_queries() {
                        fs::rename(fixture.join("a"), fixture.join("retired")).unwrap();
                        if changed_object {
                            fs::create_dir(fixture.join("a")).unwrap();
                            fs::rename(fixture.join("retired/w"), fixture.join("a/w")).unwrap();
                        } else {
                            fs::create_dir_all(fixture.join("a/w")).unwrap();
                        }
                    }
                }
            };
            let mut walk = ParentSelectionWalk::start(
                start,
                &target,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook),
            )
            .unwrap();
            assert!(walk.select_parent().unwrap());
            let incomplete = if child_selected {
                [walk.current.as_ref(), target.as_ref()]
            } else {
                [walk.departed[0].as_ref(), target.as_ref()]
            };
            let missing = graph::verify_roots_controlled(
                incomplete,
                VerificationControl::unbounded(),
                |checked| walk.recheck_relations(&checked),
            );
            assert!(matches!(
                missing,
                Err(IdentityError::Verification(
                    VerificationError::MissingDependency
                ))
            ));
            armed.set(true);
            let count = OpenCountScope::start().unwrap();
            assert!(matches!(walk.finish(), Err(IdentityError::Changed)));
            assert_eq!(
                queries.get(),
                3 * native_queries() + if changed_object { 4 } else { 2 }
            );
            assert_eq!(
                count.finish().unwrap(),
                u64::try_from(3 * native_opens() + 1).unwrap()
            );
        }
    }
}
