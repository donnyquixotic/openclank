use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
    fixture_metadata_enabled,
};
use std::cell::Cell;
use std::io;

fn observation() -> Result<Option<(Fixture, ContextObservation)>, Box<dyn std::error::Error>> {
    let fixture = Fixture::new("repo", "repo")?;
    let Some(origins) = fixture.origins(Path::new("data"))? else {
        return Ok(None);
    };
    let Some(context) = observed(origins)? else {
        return Ok(None);
    };
    let RootContext::NotExcluded(observation) = context else {
        return Err(io::Error::other("disjoint fixture data excluded the repository").into());
    };
    Ok(Some((fixture, observation)))
}

#[test]
fn root_data_ancestry_controls_cover_native_selection_comparison_and_both_final_guards() {
    let scratch = Scratch::created("root-data-controls");
    fs::create_dir(scratch.join("child")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let child = parent.open_child(OsStr::new("child")).unwrap();
    let namespace = NativeDirectory::open(Path::new("/")).unwrap();
    for (worktree, data, excluded, total, opens) in [
        (
            &child,
            &child,
            true,
            8 * native_queries() + 2,
            u64::try_from(8 * native_opens()).unwrap(),
        ),
        (
            &child,
            &parent,
            true,
            11 * native_queries() + 16,
            u64::try_from(11 * native_opens() + 3).unwrap(),
        ),
        (
            &namespace,
            &child,
            false,
            12 * native_queries() + 2,
            u64::try_from(12 * native_opens()).unwrap(),
        ),
    ] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || queries.set(queries.get() + 1);
        let scope = OpenCountScope::start().unwrap();
        let result = data_ancestor(
            worktree,
            data,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        )
        .unwrap();
        assert_eq!(matches!(result, ControlFlow::Break(())), excluded);
        if let ControlFlow::Continue(root) = result {
            assert_eq!(root.canonical_path(), Path::new("/"));
        }
        assert_eq!(queries.get(), total);
        assert_eq!(scope.finish().unwrap(), opens);
        for stop in 1..=total {
            let cancel = CancellationToken::new();
            let queries = Cell::new(0);
            let hook = || {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            };
            assert!(matches!(
                data_ancestor(
                    worktree,
                    data,
                    VerificationControl::with_query_hook(deadline(), &cancel, &hook)
                ),
                Err(ContextError::Cancelled)
            ));
            assert_eq!(queries.get(), stop);
        }
    }
}

#[test]
fn root_classification_and_namespace_relationship_control_every_local_query() {
    let Some((_fixture, observation)) = observation().unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    directory_mount_controlled(&observation.namespace_root, control).unwrap();
    directory_mount_controlled(observation.ancestors.directories().last().unwrap(), control)
        .unwrap();
    let profiles = queries.get();
    for relationship in [false, true] {
        queries.set(0);
        if relationship {
            require_namespace_root(&observation.namespace_root, &observation.ancestors, control)
                .unwrap();
            assert_eq!(queries.get(), profiles + 2);
        } else {
            assert!(matches!(
                classify(&observation.origins, &observation.ancestors, control),
                Ok(ControlFlow::Continue(true))
            ));
            assert_eq!(
                queries.get(),
                2 * (1 + observation.ancestors.directories().count())
            );
        }
        let total = queries.get();
        for stop in 1..=total {
            let cancel = CancellationToken::new();
            let queries = Cell::new(0);
            let hook = || {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            };
            let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
            let result = if relationship {
                require_namespace_root(&observation.namespace_root, &observation.ancestors, control)
            } else {
                classify(&observation.origins, &observation.ancestors, control).map(|_| ())
            };
            assert!(matches!(result, Err(ContextError::Cancelled)));
            assert_eq!(queries.get(), stop);
        }
    }
}

#[test]
fn root_default_observation_retains_controlled_origin_and_data_first_cuts() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    for stop in [
        None,
        Some(1),
        Some(4 * native_queries()),
        Some(4 * native_queries() + 1),
        Some(8 * native_queries()),
        Some(8 * native_queries() + 1),
        Some(8 * native_queries() + 2),
        Some(8 * native_queries() + 3),
        Some(10 * native_queries() + 8 + 2 * usize::from(fixture_metadata_enabled())),
        Some(10 * native_queries() + 9 + 2 * usize::from(fixture_metadata_enabled())),
        Some(10 * native_queries() + 10 + 2 * usize::from(fixture_metadata_enabled())),
        Some(10 * native_queries() + 11 + 2 * usize::from(fixture_metadata_enabled())),
        Some(13 * native_queries() + 10 + 2 * usize::from(fixture_metadata_enabled())),
        Some(13 * native_queries() + 11 + 2 * usize::from(fixture_metadata_enabled())),
        Some(13 * native_queries() + 14 + 2 * usize::from(fixture_metadata_enabled())),
        Some(13 * native_queries() + 15 + 2 * usize::from(fixture_metadata_enabled())),
        Some(13 * native_queries() + 18 + 2 * usize::from(fixture_metadata_enabled())),
        Some(13 * native_queries() + 19 + 2 * usize::from(fixture_metadata_enabled())),
        Some(16 * native_queries() + 18 + 2 * usize::from(fixture_metadata_enabled())),
        Some(16 * native_queries() + 19 + 2 * usize::from(fixture_metadata_enabled())),
        Some(20 * native_queries() + 18 + 2 * usize::from(fixture_metadata_enabled())),
    ] {
        let Some(origins) = fixture.origins(Path::new(".")).unwrap() else {
            return;
        };
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if Some(queries.get()) == stop {
                cancel.cancel();
            }
        };
        let deadline = deadline();
        let result = RootContext::observe_controlled(
            origins,
            deadline,
            &cancel,
            VerificationControl::with_query_hook(deadline, &cancel, &hook),
        );
        match stop {
            None => {
                assert!(matches!(result, Ok(RootContext::Excluded)));
                assert_eq!(
                    queries.get(),
                    20 * native_queries() + 18 + 2 * usize::from(fixture_metadata_enabled())
                );
            }
            Some(stop) => {
                assert!(matches!(result, Err(ContextError::Cancelled)));
                assert_eq!(queries.get(), stop);
            }
        }
    }
}

#[test]
fn root_metadata_controls_keep_both_origin_root_cuts_and_namespace_relationship() {
    let Some((_fixture, observation)) = observation().unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let deadline = deadline();
    let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
    let expected = checks::tests::inventory(&observation).queries();
    recheck_metadata_controlled(
        &observation.origins,
        &observation.namespace_root,
        &observation.ancestors,
        deadline,
        &cancel,
        control,
    )
    .unwrap();
    assert_eq!(queries.get(), expected);
    for stop in 1..=expected {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        assert!(matches!(
            recheck_metadata_controlled(
                &observation.origins,
                &observation.namespace_root,
                &observation.ancestors,
                deadline,
                &cancel,
                VerificationControl::with_query_hook(deadline, &cancel, &hook)
            ),
            Err(ContextError::Cancelled)
        ));
        assert_eq!(queries.get(), stop);
    }
}

#[test]
fn root_local_controls_keep_original_deadline_at_actual_final_queries() {
    let scratch = Scratch::created("root-data-deadline");
    let native = NativeDirectory::open(&scratch).unwrap();
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 4 * native_queries() + 2 {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    assert!(matches!(
        data_ancestor(
            &native,
            &native,
            VerificationControl::with_query_hook(deadline, &cancel, &hook)
        ),
        Err(ContextError::TimedOut)
    ));
    assert_eq!(queries.get(), 4 * native_queries() + 2);
    let Some((_fixture, observation)) = observation().unwrap() else {
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0);
    let count = || queries.set(queries.get() + 1);
    require_namespace_root(
        &observation.namespace_root,
        &observation.ancestors,
        VerificationControl::with_query_hook(deadline, &cancel, &count),
    )
    .unwrap();
    let total = queries.get();
    queries.set(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == total {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    assert!(matches!(
        require_namespace_root(
            &observation.namespace_root,
            &observation.ancestors,
            VerificationControl::with_query_hook(deadline, &cancel, &hook)
        ),
        Err(ContextError::TimedOut)
    ));
    assert_eq!(queries.get(), total);
}

#[test]
fn root_local_controls_preserve_native_failure_before_cancellation_and_preempt_io() {
    let scratch = Scratch::created("root-data-error");
    fs::create_dir(scratch.join("data")).unwrap();
    let native = NativeDirectory::open(&scratch.join("data")).unwrap();
    fs::remove_dir(scratch.join("data")).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 9 - native_queries() {
            cancel.cancel();
        }
    };
    assert!(
        matches!(data_ancestor(&native, &native, VerificationControl::with_query_hook(deadline(), &cancel, &hook)), Err(ContextError::Identity(crate::filesystem::identity::IdentityError::Io(error))) if error.kind() == io::ErrorKind::NotFound)
    );
    assert!(cancel.is_cancelled());
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(origins) = fixture.origins(Path::new("data")).unwrap() else {
        return;
    };
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        RootContext::observe(origins, deadline(), &cancel),
        Err(ContextError::Cancelled)
    ));
    assert_eq!(scope.finish().unwrap(), 0);
}
