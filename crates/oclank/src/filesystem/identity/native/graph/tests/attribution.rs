use super::*;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
    fixture_metadata_enabled,
};
use std::ffi::OsStr;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[test]
fn native_attribution_opening_keeps_first_request_for_shared_anchors_and_repeated_roots() {
    let selected_query = if fixture_metadata_enabled() { 3 } else { 1 };
    for (change, expected_root, stop) in [
        ("anchor", 0, selected_query),
        ("child", 0, native_queries() + selected_query),
        ("second", 1, 2 * native_queries() + selected_query),
    ] {
        let scratch = Scratch::created("native-attribution-open");
        fs::create_dir_all(scratch.join("tree/child")).unwrap();
        fs::create_dir(scratch.join("other")).unwrap();
        symlink("tree", scratch.join("alias")).unwrap();
        let parent = NativeDirectory::open(&scratch.join("alias")).unwrap();
        let child = parent.open_child(OsStr::new("child")).unwrap();
        let second = NativeDirectory::open(&scratch.join("other")).unwrap();
        match change {
            "anchor" => fs::remove_file(scratch.join("alias")).unwrap(),
            "child" => fs::rename(scratch.join("tree/child"), scratch.join("tree/old")).unwrap(),
            _ => fs::remove_dir(scratch.join("other")).unwrap(),
        }
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let called = Cell::new(false);
        let error = verify_roots_attributed_controlled(
            [
                child.as_ref(),
                second.as_ref(),
                child.as_ref(),
                parent.as_ref(),
            ],
            VerificationControl::with_query_hook(
                Instant::now() + Duration::from_secs(10),
                &cancel,
                &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == stop {
                        cancel.cancel();
                    }
                },
            ),
            |_| {
                called.set(true);
                Ok::<_, IdentityError>(())
            },
        )
        .unwrap_err();
        assert!(
            matches!(error, GraphFailure::Directory {root, error: IdentityError::Io(error)} if root==expected_root && error.kind()==io::ErrorKind::NotFound)
        );
        assert_eq!(seen.get(), stop);
        assert!(!called.get());
    }
}

#[test]
fn native_attribution_closing_keeps_original_request_and_never_releases_candidate() {
    let selected_query = if fixture_metadata_enabled() { 3 } else { 1 };
    for (change, expected_root, queries) in [
        ("anchor", 0, 5 * native_queries() + selected_query),
        ("child", 0, 4 * native_queries() + selected_query),
        ("second", 1, 3 * native_queries() + selected_query),
    ] {
        let scratch = Scratch::created("native-attribution-close");
        fs::create_dir_all(scratch.join("tree/child")).unwrap();
        fs::create_dir(scratch.join("other")).unwrap();
        symlink("tree", scratch.join("alias")).unwrap();
        let parent = NativeDirectory::open(&scratch.join("alias")).unwrap();
        let child = parent.open_child(OsStr::new("child")).unwrap();
        let second = NativeDirectory::open(&scratch.join("other")).unwrap();
        let seen = Cell::new(0);
        let called = Cell::new(false);
        let error = verify_roots_attributed_controlled(
            [
                child.as_ref(),
                second.as_ref(),
                child.as_ref(),
                parent.as_ref(),
            ],
            VerificationControl::with_query_hook(
                Instant::now() + Duration::from_secs(10),
                &CancellationToken::new(),
                &|| seen.set(seen.get() + 1),
            ),
            |checked| {
                checked.require(&child)?;
                called.set(true);
                match change {
                    "anchor" => fs::remove_file(scratch.join("alias")).unwrap(),
                    "child" => {
                        fs::rename(scratch.join("tree/child"), scratch.join("tree/old")).unwrap();
                    }
                    _ => fs::remove_dir(scratch.join("other")).unwrap(),
                }
                Ok::<_, IdentityError>(7)
            },
        )
        .unwrap_err();
        assert!(called.get());
        assert!(
            matches!(error, GraphFailure::Directory {root, error: IdentityError::Io(error)} if root==expected_root && error.kind()==io::ErrorKind::NotFound)
        );
        assert_eq!(seen.get(), queries);
    }
}

#[test]
fn native_attribution_keeps_distinct_selections_of_one_object_and_original_duplicate_positions() {
    let scratch = Scratch::created("native-attribution-aliases");
    fs::create_dir(scratch.join("tree")).unwrap();
    symlink("tree", scratch.join("a")).unwrap();
    symlink("tree", scratch.join("b")).unwrap();
    let a = NativeDirectory::open(&scratch.join("a")).unwrap();
    let b = NativeDirectory::open(&scratch.join("b")).unwrap();
    assert!(super::super::super::super::same_directory(a.directory(), b.directory()).unwrap());
    fs::remove_file(scratch.join("b")).unwrap();
    let count = OpenCountScope::start().unwrap();
    let error = verify_roots_attributed_controlled(
        [a.as_ref(), a.as_ref(), b.as_ref()],
        VerificationControl::unbounded(),
        |_| Ok::<_, IdentityError>(()),
    )
    .unwrap_err();
    assert!(
        matches!(error, GraphFailure::Directory {root: 2, error: IdentityError::Io(error)} if error.kind()==io::ErrorKind::NotFound)
    );
    assert_eq!(
        count.finish().unwrap(),
        u64::try_from(native_opens() + usize::from(!fixture_metadata_enabled())).unwrap()
    );
}

#[test]
fn native_attribution_preserves_local_error_and_distinguishes_owner_controls_without_closing_io() {
    #[derive(Debug)]
    enum Local {
        Refused,
    }
    let scratch = Scratch::created("native-attribution-local");
    let root = NativeDirectory::open(&scratch).unwrap();
    let count = OpenCountScope::start().unwrap();
    let error = verify_roots_attributed_controlled(
        [root.as_ref()],
        VerificationControl::unbounded(),
        |_| Err::<(), _>(Local::Refused),
    )
    .unwrap_err();
    assert!(matches!(error, GraphFailure::Local(Local::Refused)));
    assert_eq!(
        count.finish().unwrap(),
        u64::try_from(native_opens()).unwrap()
    );
    for preempted in [false, true] {
        let cancel = CancellationToken::new();
        if preempted {
            cancel.cancel();
        }
        let called = Cell::new(false);
        let count = OpenCountScope::start().unwrap();
        let error = verify_roots_attributed_controlled(
            [root.as_ref()],
            VerificationControl::bounded(Instant::now() + Duration::from_secs(10), &cancel),
            |_| {
                called.set(true);
                cancel.cancel();
                Ok::<_, IdentityError>(7)
            },
        )
        .unwrap_err();
        assert!(matches!(
            error,
            GraphFailure::Owner(IdentityError::Verification(VerificationError::Cancelled))
        ));
        assert_eq!(called.get(), !preempted);
        assert_eq!(
            count.finish().unwrap(),
            if preempted {
                0
            } else {
                u64::try_from(native_opens()).unwrap()
            }
        );
    }
}

#[test]
fn native_attribution_controls_every_query_and_preserves_root_through_reverse_closing() {
    let scratch = Scratch::created("native-attribution-controls");
    fs::create_dir(scratch.join("a")).unwrap();
    fs::create_dir(scratch.join("b")).unwrap();
    let a = NativeDirectory::open(&scratch.join("a")).unwrap();
    let b = NativeDirectory::open(&scratch.join("b")).unwrap();
    for stop in 1..=4 * native_queries() {
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let called = Cell::new(false);
        let error = verify_roots_attributed_controlled(
            [a.as_ref(), a.as_ref(), b.as_ref()],
            VerificationControl::with_query_hook(
                Instant::now() + Duration::from_secs(10),
                &cancel,
                &|| {
                    seen.set(seen.get() + 1);
                    if seen.get() == stop {
                        cancel.cancel();
                    }
                },
            ),
            |checked| {
                called.set(true);
                checked.require(&b)
            },
        )
        .unwrap_err();
        let expected_root = if (native_queries() + 1..=3 * native_queries()).contains(&stop) {
            2
        } else {
            0
        };
        assert!(
            matches!(error, GraphFailure::Directory {root, error: IdentityError::Verification(VerificationError::Cancelled)} if root==expected_root),
            "query{stop}: {error:?}"
        );
        assert_eq!(seen.get(), stop);
        assert_eq!(called.get(), stop > 2 * native_queries());
    }
}

#[test]
fn native_attribution_keeps_original_deadline_at_opening_and_closing_native_queries() {
    let scratch = Scratch::created("native-attribution-deadline");
    let root = NativeDirectory::open(&scratch).unwrap();
    for stop in [1, 2 * native_queries()] {
        let end = Instant::now() + Duration::from_secs(1);
        let seen = Cell::new(0);
        let error = verify_roots_attributed_controlled(
            [root.as_ref()],
            VerificationControl::with_query_hook(end, &CancellationToken::new(), &|| {
                seen.set(seen.get() + 1);
                if seen.get() == stop {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                }
            }),
            |checked| checked.require(&root),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            GraphFailure::Directory {
                root: 0,
                error: IdentityError::Verification(VerificationError::TimedOut)
            }
        ));
        assert_eq!(seen.get(), stop);
    }
}

#[test]
fn native_attribution_final_owner_stop_discards_candidate_after_actual_closing() {
    let scratch = Scratch::created("native-attribution-final-stop");
    let root = NativeDirectory::open(&scratch).unwrap();
    let cancel = CancellationToken::new();
    let checked = Cell::new(0);
    let count = OpenCountScope::start().unwrap();
    let frame = CheckFrame {
        graph: DirectoryGraph::collect([root.as_ref()]).unwrap(),
        control: VerificationControl::bounded(Instant::now() + Duration::from_secs(10), &cancel),
        owner: PhantomData,
    };
    let result = frame.run_attributed_with(
        |view| {
            view.require(&root)?;
            Ok::<_, IdentityError>(7)
        },
        |directory, control| {
            directory.check_local(control)?;
            checked.set(checked.get() + 1);
            if checked.get() == 2 {
                cancel.cancel();
            }
            Ok(())
        },
    );
    assert!(matches!(
        result,
        Err(GraphFailure::Owner(IdentityError::Verification(
            VerificationError::Cancelled
        )))
    ));
    assert_eq!(checked.get(), 2);
    assert_eq!(
        count.finish().unwrap(),
        u64::try_from(2 * native_opens()).unwrap()
    );
}
