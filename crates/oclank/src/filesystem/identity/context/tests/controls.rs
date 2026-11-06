use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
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
        (&child, &child, true, 130, 32),
        (&child, &parent, true, 180, 44),
        (&namespace, &child, false, 114, 28),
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
        Some(32),
        Some(33),
        Some(64),
        Some(97),
        Some(234),
        Some(235),
        Some(266),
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
                assert_eq!(queries.get(), 266);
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
    observation.origins.recheck_controlled(control).unwrap();
    observation
        .namespace_root
        .recheck_controlled(control)
        .unwrap();
    let identities = queries.get();
    require_namespace_root(&observation.namespace_root, &observation.ancestors, control).unwrap();
    let expected = identities + queries.get();
    queries.set(0);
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
        if queries.get() == 66 {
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
    assert_eq!(queries.get(), 66);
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
    let hook = || cancel.cancel();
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
