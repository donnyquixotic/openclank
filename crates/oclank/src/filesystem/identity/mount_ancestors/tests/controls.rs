use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
    fixture_metadata_enabled,
};
use std::cell::Cell;
use std::io;

pub(super) fn fixture_mount(
    directory: &NativeDirectory,
) -> Result<Option<MountIdentity>, NameProfileError> {
    match directory_mount(directory) {
        Err(NameProfileError::Unsupported)
            if std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").is_none() =>
        {
            Ok(None)
        }
        result => result.map(Some),
    }
}

#[test]
fn mount_collection_controls_every_local_query_and_retains_original_parent_and_callbacks() {
    let scratch = Scratch::created("mount-collection-controls");
    fs::create_dir(scratch.join("child")).unwrap();
    let root = NativeDirectory::open(&scratch).unwrap();
    let child = root.open_child(OsStr::new("child")).unwrap();
    let Some(wanted) = fixture_mount(&root).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let callbacks = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    let selected = collect_ancestors_controlled(Arc::clone(&child), &root, wanted, control, || {
        callbacks.set(callbacks.get() + 1);
        Ok(())
    })
    .unwrap();
    assert_eq!(queries.get(), 13 * native_queries() + 118);
    assert_eq!(
        scope.finish().unwrap(),
        u64::try_from(13 * native_opens() + 15).unwrap()
    );
    assert_eq!(callbacks.get(), 2);
    assert_eq!(selected.len(), 2);
    assert!(Arc::ptr_eq(&selected[0], &child));
    assert!(Arc::ptr_eq(&selected[1], &root));
    for stop in 1..=13 * native_queries() + 118 {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        assert!(matches!(
            collect_ancestors_controlled(
                Arc::clone(&child),
                &root,
                wanted,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook),
                || Ok(())
            ),
            Err(MountAncestorError::Cancelled)
        ));
        assert_eq!(queries.get(), stop);
    }
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    assert!(
        matches!(collect_ancestors_controlled(Arc::clone(&child), &root, wanted, control, || { cancel.cancel(); Err(IdentityError::Io(io::Error::from(io::ErrorKind::PermissionDenied)).into()) }), Err(MountAncestorError::Identity(IdentityError::Io(error))) if error.kind() == io::ErrorKind::PermissionDenied)
    );
    assert_eq!(queries.get(), 0);
}

#[test]
fn mount_chain_and_complete_recheck_keep_original_controls_on_both_sides_of_kernel_table() {
    let scratch = Scratch::created("mount-chain-controls");
    fs::create_dir(scratch.join("child")).unwrap();
    let root = DirectoryIdentity::open(&scratch.join("child")).unwrap();
    let Some(observation) = observed(&root) else {
        return;
    };
    let nodes = observation.ancestors.len();
    let identities = nodes + 1;
    let profiles = nodes + 1;
    let relations = nodes - 1;
    let chain_queries = 2 * native_queries() * identities + 16 * profiles + 10 * relations + 8;
    assert!(nodes >= 3);
    for complete in [false, true] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || queries.set(queries.get() + 1);
        let deadline = deadline();
        let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
        if complete {
            observation
                .recheck_controlled(deadline, &cancel, control)
                .unwrap();
        } else {
            observation.recheck_chain_controlled(control).unwrap();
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
}

#[test]
fn mount_default_wrappers_preserve_original_preemption_before_native_io() {
    let (_scratch, root) = fixture();
    let Some(observation) = observed(&root) else {
        return;
    };
    let cancel = CancellationToken::new();
    cancel.cancel();
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        observation.recheck_chain(deadline(), &cancel),
        Err(MountAncestorError::Cancelled)
    ));
    assert!(matches!(
        observation.recheck(deadline(), &cancel),
        Err(MountAncestorError::Cancelled)
    ));
    let cancel = CancellationToken::new();
    assert!(matches!(
        observation.recheck_chain(Instant::now(), &cancel),
        Err(MountAncestorError::TimedOut)
    ));
    assert!(matches!(
        observation.recheck(Instant::now(), &cancel),
        Err(MountAncestorError::TimedOut)
    ));
    assert_eq!(scope.finish().unwrap(), 0);
}

#[test]
fn mount_collection_keeps_actual_expiry_and_original_native_error_before_cancellation() {
    let scratch = Scratch::created("mount-collection-errors");
    let root = NativeDirectory::open(&scratch).unwrap();
    let Some(wanted) = fixture_mount(&root).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == native_queries() + 18 {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    assert!(matches!(
        collect_ancestors_controlled(
            Arc::clone(&root),
            &root,
            wanted,
            VerificationControl::with_query_hook(deadline, &cancel, &hook),
            || Ok(())
        ),
        Err(MountAncestorError::TimedOut)
    ));
    assert_eq!(queries.get(), native_queries() + 18);
    fs::create_dir(scratch.join("missing")).unwrap();
    let missing = NativeDirectory::open(&scratch.join("missing")).unwrap();
    fs::remove_dir(scratch.join("missing")).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 9 - native_queries() {
            cancel.cancel();
        }
    };
    let scope = OpenCountScope::start().unwrap();
    assert!(
        matches!(collect_ancestors_controlled(missing, &root, wanted, VerificationControl::with_query_hook(Instant::now() + Duration::from_secs(10), &cancel, &hook), || Ok(())), Err(MountAncestorError::Name(NameProfileError::Identity(IdentityError::Io(error)))) if error.kind() == io::ErrorKind::NotFound)
    );
    assert!(cancel.is_cancelled());
    assert_eq!(
        scope.finish().unwrap(),
        u64::try_from(native_opens() / 2).unwrap()
    );
}

#[test]
fn mount_collection_keeps_callback_guard_cuts_and_refuses_changed_original_parent() {
    let scratch = Scratch::created("mount-collection-callback");
    fs::create_dir(scratch.join("child")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let child = parent.open_child(OsStr::new("child")).unwrap();
    let Some(wanted) = fixture_mount(&parent).unwrap() else {
        return;
    };
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let callbacks = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let result = collect_ancestors_controlled(
        child,
        &parent,
        wanted,
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        || {
            callbacks.set(callbacks.get() + 1);
            if callbacks.get() == 2 {
                let moved = scratch.with_extension("moved");
                fs::rename(scratch.as_ref(), &moved).unwrap();
                fs::create_dir(scratch.as_ref()).unwrap();
                fs::rename(moved, scratch.join("retired")).unwrap();
            }
            Ok(())
        },
    );
    assert!(matches!(
        result,
        Err(MountAncestorError::Name(NameProfileError::Identity(
            IdentityError::Changed
        )))
    ));
    assert_eq!(callbacks.get(), 2);
    assert_eq!(
        queries.get(),
        7 * native_queries() + 46 + if fixture_metadata_enabled() { 3 } else { 4 }
    );
    assert!(matches!(parent.recheck(), Err(IdentityError::Changed)));
}
