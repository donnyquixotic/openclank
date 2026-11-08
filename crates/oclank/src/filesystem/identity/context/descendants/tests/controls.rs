use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
    fixture_metadata_enabled,
};
use std::cell::Cell;
use std::time::Duration;

fn fixture() -> Option<(Fixture, ContextObservation)> {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        assert_ne!(
            std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").as_deref(),
            Some(OsStr::new("1"))
        );
        return None;
    };
    fs::create_dir(Path::new(fixture.discovery.worktree().recorded_path()).join("child")).unwrap();
    Some((fixture, root))
}

#[test]
fn context_chain_controls_cover_original_worktree_and_retained_child_queries() {
    let Some((_fixture, root)) = fixture() else {
        return;
    };
    let cancel = CancellationToken::new();
    let cursor = root.directory(deadline(), &cancel).unwrap();
    let child = included(
        cursor
            .select_directory(OsStr::new("child"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    for (directory, total, opens) in [
        (
            &cursor,
            u64::try_from(6 * native_queries() + 18).unwrap(),
            u64::try_from(6 * native_opens() + 2).unwrap(),
        ),
        (
            &child,
            u64::try_from(24 * native_queries() + 28).unwrap(),
            u64::try_from(24 * native_opens() + 3).unwrap(),
        ),
    ] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || queries.set(queries.get() + 1);
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let scope = OpenCountScope::start().unwrap();
        directory.recheck_chain(control).unwrap();
        assert_eq!(queries.get(), total);
        assert_eq!(scope.finish().unwrap(), opens);
        for cancel_at in 1..=total {
            let cancel = CancellationToken::new();
            let queries = Cell::new(0_u64);
            let hook = || {
                queries.set(queries.get() + 1);
                if queries.get() == cancel_at {
                    cancel.cancel();
                }
            };
            let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
            assert!(matches!(
                directory.recheck_chain(control),
                Err(ContextError::Cancelled)
            ));
            assert_eq!(queries.get(), cancel_at);
        }
    }
}

#[test]
fn context_directory_controls_keep_default_local_selection_and_comparison_queries() {
    let Some((_fixture, root)) = fixture() else {
        return;
    };
    let cancel = CancellationToken::new();
    let cursor = root.directory(deadline(), &cancel).unwrap();
    let queries = Cell::new(0_u64);
    let hook = || queries.set(queries.get() + 1);
    let operation_deadline = deadline();
    let control = VerificationControl::with_query_hook(operation_deadline, &cancel, &hook);
    let selected = included(
        cursor
            .select_directory_controlled(OsStr::new("child"), operation_deadline, &cancel, control)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        selected.native().canonical_path(),
        cursor.native().canonical_path().join("child")
    );
    assert_eq!(
        queries.get(),
        u64::try_from(2 * native_queries() + 8 + 2 * usize::from(fixture_metadata_enabled()))
            .unwrap()
    );
    for cancel_at in 1_u64
        ..=u64::try_from(2 * native_queries() + 8 + 2 * usize::from(fixture_metadata_enabled()))
            .unwrap()
    {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == cancel_at {
                cancel.cancel();
            }
        };
        let operation_deadline = deadline();
        let control = VerificationControl::with_query_hook(operation_deadline, &cancel, &hook);
        assert!(matches!(
            cursor.select_directory_controlled(
                OsStr::new("child"),
                operation_deadline,
                &cancel,
                control
            ),
            Err(ContextError::Cancelled)
        ));
        assert_eq!(queries.get(), cancel_at);
    }
    let outside = Fixture::new("workspace/repo", "workspace").unwrap();
    let Some(outside_root) = super::root(&outside).unwrap() else {
        assert_ne!(
            std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").as_deref(),
            Some(OsStr::new("1"))
        );
        return;
    };
    let cursor = outside_root
        .directory(deadline(), &CancellationToken::new())
        .unwrap();
    for cancel_at in 0_u64
        ..=u64::try_from(2 * native_queries() + 10 + 2 * usize::from(fixture_metadata_enabled()))
            .unwrap()
    {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || {
            queries.set(queries.get() + 1);
            if cancel_at != 0 && queries.get() == cancel_at {
                cancel.cancel();
            }
        };
        let operation_deadline = deadline();
        let control = VerificationControl::with_query_hook(operation_deadline, &cancel, &hook);
        let result = cursor.select_directory_controlled(
            OsStr::new("repo"),
            operation_deadline,
            &cancel,
            control,
        );
        if cancel_at == 0 {
            assert!(matches!(result, Ok(DirectoryContext::NotExcluded(_))));
            assert_eq!(
                queries.get(),
                u64::try_from(
                    2 * native_queries() + 10 + 2 * usize::from(fixture_metadata_enabled())
                )
                .unwrap()
            );
        } else {
            assert!(matches!(result, Err(ContextError::Cancelled)));
            assert_eq!(queries.get(), cancel_at);
        }
    }
}

#[test]
fn context_chain_controls_expire_at_name_identity_and_parent_native_queries() {
    let Some((_fixture, root)) = fixture() else {
        return;
    };
    let cancel = CancellationToken::new();
    let cursor = root.directory(deadline(), &cancel).unwrap();
    let child = included(
        cursor
            .select_directory(OsStr::new("child"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    for expires_at in [
        1_u64,
        u64::try_from(2 * native_queries() + 9).unwrap(),
        u64::try_from(10 * native_queries() + 19).unwrap(),
    ] {
        let cancel = CancellationToken::new();
        let operation_deadline = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0_u64);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == expires_at {
                std::thread::sleep(operation_deadline.saturating_duration_since(Instant::now()));
            }
        };
        let control = VerificationControl::with_query_hook(operation_deadline, &cancel, &hook);
        assert!(matches!(
            child.recheck_chain(control),
            Err(ContextError::TimedOut)
        ));
        assert_eq!(queries.get(), expires_at);
    }
}
