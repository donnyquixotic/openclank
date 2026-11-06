use super::*;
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
    fs::write(
        Path::new(fixture.discovery.worktree().recorded_path()).join("file"),
        b"unread fixture",
    )
    .unwrap();
    Some((fixture, root))
}

#[test]
fn regular_local_controls_cover_all_eleven_original_metadata_queries() {
    let Some((_fixture, root)) = fixture() else {
        return;
    };
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let file = selected(
        directory
            .select_regular(OsStr::new("file"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    file.recheck_local(control).unwrap();
    assert_eq!(queries.get(), 11);
    for cancel_at in 1..=11 {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == cancel_at {
                cancel.cancel();
            }
        };
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        assert!(matches!(
            file.recheck_local(control),
            Err(SelectionError::Context(ContextError::Cancelled))
        ));
        assert_eq!(queries.get(), cancel_at);
    }
}

#[test]
fn regular_local_controls_keep_actual_named_lookup_io_failure_before_cancellation() {
    let Some((fixture, root)) = fixture() else {
        return;
    };
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let file = selected(
        directory
            .select_regular(OsStr::new("file"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    let path = Path::new(fixture.discovery.worktree().recorded_path()).join("file");
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 4 {
            fs::remove_file(&path).unwrap();
        }
        if queries.get() == 5 {
            cancel.cancel();
        }
    };
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    assert!(
        matches!(file.recheck_local(control), Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
    assert!(cancel.is_cancelled());
    assert_eq!(queries.get(), 5);
}

#[test]
fn readable_controls_guard_default_kernel_open_comparison_and_stamp_boundaries() {
    let Some((_fixture, root)) = fixture() else {
        return;
    };
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let file = selected(
        directory
            .select_regular(OsStr::new("file"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    let kernel = Procfs::open().unwrap();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let operation_deadline = deadline();
    let control = VerificationControl::with_query_hook(operation_deadline, &cancel, &hook);
    let readable = kernel
        .reopen_regular_controlled(&file, operation_deadline, &cancel, control)
        .unwrap();
    assert_eq!(queries.get(), 61);
    let flags = rustix::fs::fcntl_getfl(&readable).unwrap();
    assert_eq!(flags & OFlags::ACCMODE, OFlags::RDONLY);
    assert!(!flags.contains(OFlags::PATH));
    for cancel_at in [1, 27, 28, 29, 30, 31, 32, 33, 34, 35, 61] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == cancel_at {
                cancel.cancel();
            }
        };
        let operation_deadline = deadline();
        let control = VerificationControl::with_query_hook(operation_deadline, &cancel, &hook);
        assert!(matches!(
            kernel.reopen_regular_controlled(&file, operation_deadline, &cancel, control),
            Err(SelectionError::Context(ContextError::Cancelled))
        ));
        assert_eq!(queries.get(), cancel_at);
    }
    for cancel_before in [false, true] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == 28 {
                cancel.cancel();
            }
        };
        let operation_deadline = deadline();
        let control = VerificationControl::with_query_hook(operation_deadline, &cancel, &hook);
        assert!(matches!(
            kernel.reopen_regular_raced_controlled(
                &file,
                operation_deadline,
                &cancel,
                control,
                || {
                    if cancel_before {
                        cancel.cancel();
                    }
                },
                |_| panic!("cancelled native open reached descriptor callback")
            ),
            Err(SelectionError::Context(ContextError::Cancelled))
        ));
        assert_eq!(queries.get(), if cancel_before { 27 } else { 28 });
    }
}

#[test]
fn readable_controls_reject_original_deadline_at_open_and_closing_kernel_queries() {
    let Some((_fixture, root)) = fixture() else {
        return;
    };
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let file = selected(
        directory
            .select_regular(OsStr::new("file"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    let kernel = Procfs::open().unwrap();
    for expires_at in [28, 35, 61] {
        let cancel = CancellationToken::new();
        let operation_deadline = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == expires_at {
                std::thread::sleep(operation_deadline.saturating_duration_since(Instant::now()));
            }
        };
        let control = VerificationControl::with_query_hook(operation_deadline, &cancel, &hook);
        assert!(matches!(
            kernel.reopen_regular_controlled(&file, operation_deadline, &cancel, control),
            Err(SelectionError::Context(ContextError::TimedOut))
        ));
        assert_eq!(queries.get(), expires_at);
    }
}

#[test]
fn readable_controls_preserve_actual_permission_error_and_withhold_cancelled_open() {
    let Some((fixture, root)) = fixture() else {
        return;
    };
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let file = selected(
        directory
            .select_regular(OsStr::new("file"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    let kernel = Procfs::open().unwrap();
    let path = Path::new(fixture.discovery.worktree().recorded_path()).join("file");
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 28 {
            cancel.cancel();
        }
    };
    let operation_deadline = deadline();
    let control = VerificationControl::with_query_hook(operation_deadline, &cancel, &hook);
    let result = kernel.reopen_regular_raced_controlled(
        &file,
        operation_deadline,
        &cancel,
        control,
        || fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap(),
        |_| panic!("cancelled or failed native open reached descriptor callback"),
    );
    if rustix::process::geteuid().is_root() {
        assert!(matches!(
            result,
            Err(SelectionError::Context(ContextError::Cancelled))
        ));
    } else {
        assert!(
            matches!(result, Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied)
        );
    }
    assert!(cancel.is_cancelled());
    assert_eq!(queries.get(), 28);
}

#[test]
fn directory_profile_control_failures_keep_existing_selection_routes() {
    let Some((_fixture, root)) = fixture() else {
        return;
    };
    let directory = root
        .directory(deadline(), &CancellationToken::new())
        .unwrap();
    for expires in [false, true] {
        let cancel = CancellationToken::new();
        let operation_deadline = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if expires {
                std::thread::sleep(operation_deadline.saturating_duration_since(Instant::now()));
            } else {
                cancel.cancel();
            }
        };
        let control = VerificationControl::with_query_hook(operation_deadline, &cancel, &hook);
        let result =
            directory_mount_controlled(directory.native(), control).map_err(SelectionError::from);
        if expires {
            assert!(matches!(
                result,
                Err(SelectionError::Context(ContextError::TimedOut))
            ));
        } else {
            assert!(matches!(
                result,
                Err(SelectionError::Context(ContextError::Cancelled))
            ));
        }
        assert_eq!(queries.get(), 1);
    }
}
