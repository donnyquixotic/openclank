use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
    fixture_metadata_enabled,
};
use std::cell::Cell;
use std::io;

fn crossing() -> Result<Option<NamespaceAncestors>, MountAncestorError> {
    let observation = match cross_mount()? {
        Some(root) => observed(&root)?,
        None => None,
    };
    if observation
        .as_ref()
        .is_some_and(|value| value.segments.len() >= 2)
    {
        return Ok(observation);
    }
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_CROSS_MOUNT_PROFILE").is_some() {
        return Err(MountAncestorError::Changed);
    }
    Ok(None)
}

fn ambient_chain_queries(observation: &NamespaceAncestors) -> usize {
    assert!(observation.root.native.input_path().is_some());
    let ancestors = observation.directories().count();
    let segments = observation.segments.len();
    let identities = ancestors + segments;
    let profiles = ancestors + segments;
    let physical_relations = ancestors - 1;
    2 * native_queries() * identities + 16 * profiles + 10 * physical_relations + 8 * segments
}

fn ambient_observation_queries(
    observation: &NamespaceAncestors,
    chain_queries: usize,
) -> Result<usize, MountAncestorError> {
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let deadline = deadline();
    let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
    for segment in &observation.segments {
        MountAncestors::observe_controlled(Arc::clone(&segment.root), deadline, &cancel, control)?;
    }
    Ok(queries.get()
        + (14 * native_queries() + 14 + 2 * usize::from(fixture_metadata_enabled()))
            * (observation.segments.len() - 1)
        + 2 * native_queries()
        + chain_queries)
}

fn verify_chains(
    observation: &NamespaceAncestors,
    chain_queries: usize,
) -> Result<(), MountAncestorError> {
    for complete in [false, true] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || queries.set(queries.get() + 1);
        let deadline = deadline();
        let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
        if complete {
            observation.recheck_controlled(deadline, &cancel, control)?;
        } else {
            observation.recheck_chain_controlled(control)?;
        }
        let total = chain_queries;
        assert_eq!(queries.get(), total);
        for stop in 1..=total {
            let cancel = CancellationToken::new();
            let queries = Cell::new(0);
            let hook = || {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
            let result = if complete {
                observation.recheck_controlled(deadline, &cancel, control)
            } else {
                observation.recheck_chain_controlled(control)
            };
            assert!(matches!(result, Err(MountAncestorError::Cancelled)));
            assert_eq!(queries.get(), stop);
        }
    }
    Ok(())
}

#[test]
fn namespace_observation_controls_all_local_queries_and_withholds_final_candidate() {
    let root = DirectoryIdentity::open(Path::new("/")).unwrap();
    let Some(_baseline) = observed(&root).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let deadline = deadline();
    let selected = NamespaceAncestors::observe_controlled(
        Arc::clone(&root),
        deadline,
        &cancel,
        VerificationControl::with_query_hook(deadline, &cancel, &hook),
    )
    .unwrap();
    assert!(Arc::ptr_eq(&root, &selected.root));
    assert_eq!(selected.segments.len(), 1);
    assert_eq!(
        queries.get(),
        24 * native_queries() + 212 + 2 * usize::from(fixture_metadata_enabled())
    );
    for stop in 1..=24 * native_queries() + 212 + 2 * usize::from(fixture_metadata_enabled()) {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let result = NamespaceAncestors::observe_controlled(
            Arc::clone(&root),
            deadline,
            &cancel,
            VerificationControl::with_query_hook(deadline, &cancel, &hook),
        );
        if (4 * native_queries() + 9..=4 * native_queries() + 48).contains(&stop) {
            assert!(matches!(
                result,
                Err(MountAncestorError::Kernel(ProcfsError::Cancelled))
            ));
        } else {
            assert!(matches!(result, Err(MountAncestorError::Cancelled)));
        }
        assert_eq!(queries.get(), stop);
    }
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get()
            == 24 * native_queries() + 212 + 2 * usize::from(fixture_metadata_enabled())
        {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    assert!(matches!(
        NamespaceAncestors::observe_controlled(
            root,
            deadline,
            &cancel,
            VerificationControl::with_query_hook(deadline, &cancel, &hook)
        ),
        Err(MountAncestorError::TimedOut)
    ));
    assert_eq!(
        queries.get(),
        24 * native_queries() + 212 + 2 * usize::from(fixture_metadata_enabled())
    );
}

#[test]
fn namespace_root_chain_controls_both_kernel_brackets_and_original_terminal_parent() {
    let root = DirectoryIdentity::open(Path::new("/")).unwrap();
    let Some(observation) = observed(&root).unwrap() else {
        return;
    };
    let total = ambient_chain_queries(&observation);
    assert_eq!(total, 4 * native_queries() + 40);
    verify_chains(&observation, total).unwrap();
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 4 * native_queries() + 40 {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    assert!(matches!(
        observation.recheck_controlled(
            deadline,
            &cancel,
            VerificationControl::with_query_hook(deadline, &cancel, &hook)
        ),
        Err(MountAncestorError::TimedOut)
    ));
    assert_eq!(queries.get(), 4 * native_queries() + 40);
}

#[test]
fn namespace_cross_mount_chain_controls_every_original_upper_relationship() {
    let Some(observation) = crossing().unwrap() else {
        return;
    };
    let total = ambient_chain_queries(&observation);
    verify_chains(&observation, total).unwrap();
    let expected = ambient_observation_queries(&observation, total).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let deadline = deadline();
    let selected = NamespaceAncestors::observe_controlled(
        Arc::clone(&observation.root),
        deadline,
        &cancel,
        VerificationControl::with_query_hook(deadline, &cancel, &hook),
    )
    .unwrap();
    assert!(Arc::ptr_eq(&selected.root, &observation.root));
    assert_eq!(selected.segments.len(), observation.segments.len());
    assert_eq!(queries.get(), expected);
    assert_eq!(
        observation.directories().last().unwrap().canonical_path(),
        Path::new("/")
    );
}

#[test]
fn namespace_upper_profile_controls_every_native_query_and_retains_parent_mount_predicates() {
    let Some(mut observation) = crossing().unwrap() else {
        return;
    };
    let lower = &mut observation.segments[0];
    let parent = lower.point.parent().unwrap().unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let mount = require_upper_mount_controlled(
        lower,
        &parent,
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
    )
    .unwrap();
    assert_eq!(queries.get(), 4 * native_queries() + 8);
    assert_eq!(mount.id, lower.mount.parent_id);
    assert_ne!(mount, lower.mount.mount);
    for stop in 1..=4 * native_queries() + 8 {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        assert!(matches!(
            require_upper_mount_controlled(
                lower,
                &parent,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook)
            ),
            Err(MountAncestorError::Cancelled)
        ));
        assert_eq!(queries.get(), stop);
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 4 * native_queries() + 8 {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    assert!(matches!(
        require_upper_mount_controlled(
            lower,
            &parent,
            VerificationControl::with_query_hook(deadline, &cancel, &hook)
        ),
        Err(MountAncestorError::TimedOut)
    ));
    lower.mount.parent_id = mount.id ^ 1;
    assert!(matches!(
        require_upper_mount_controlled(lower, &parent, VerificationControl::unbounded()),
        Err(MountAncestorError::Changed)
    ));
    lower.mount.parent_id = mount.id;
    lower.mount.mount = mount;
    assert!(matches!(
        require_upper_mount_controlled(lower, &parent, VerificationControl::unbounded()),
        Err(MountAncestorError::Changed)
    ));
}

#[test]
fn namespace_controls_keep_native_error_first_and_default_preemption() {
    let fixture = Scratch::created("namespace-control-errors");
    fs::create_dir(fixture.join("child")).unwrap();
    let root = DirectoryIdentity::open(&fixture.join("child")).unwrap();
    let Some(observation) = observed(&root).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    cancel.cancel();
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        NamespaceAncestors::observe(Arc::clone(&root), deadline(), &cancel),
        Err(MountAncestorError::Cancelled)
    ));
    assert!(matches!(
        observation.recheck(deadline(), &cancel),
        Err(MountAncestorError::Cancelled)
    ));
    let fresh = CancellationToken::new();
    assert!(matches!(
        NamespaceAncestors::observe(Arc::clone(&root), Instant::now(), &fresh),
        Err(MountAncestorError::TimedOut)
    ));
    assert!(matches!(
        observation.recheck(Instant::now(), &fresh),
        Err(MountAncestorError::TimedOut)
    ));
    assert_eq!(scope.finish().unwrap(), 0);
    fs::remove_dir(fixture.join("child")).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 9 - native_queries() {
            cancel.cancel();
        }
    };
    let deadline = deadline();
    let scope = OpenCountScope::start().unwrap();
    assert!(
        matches!(observation.recheck_controlled(deadline, &cancel, VerificationControl::with_query_hook(deadline, &cancel, &hook)), Err(MountAncestorError::Identity(IdentityError::Io(error))) if error.kind() == io::ErrorKind::NotFound)
    );
    assert_eq!(queries.get(), 9 - native_queries());
    assert_eq!(
        scope.finish().unwrap(),
        u64::try_from(native_opens() / 2).unwrap()
    );
}
