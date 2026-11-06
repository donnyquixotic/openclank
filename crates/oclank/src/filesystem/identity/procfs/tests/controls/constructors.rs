use super::*;

#[test]
fn procfs_constructor_controls_every_native_capture_and_complete_closing_query() {
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let scope = OpenCountScope::start().unwrap();
    let selected = Procfs::open_controlled(VerificationControl::with_query_hook(
        deadline(),
        &cancel,
        &hook,
    ))
    .unwrap();
    assert_eq!(queries.get(), 40);
    assert_eq!(scope.finish().unwrap(), 6);
    selected.recheck().unwrap();
    for stop in 1..=40 {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        let scope = OpenCountScope::start().unwrap();
        assert!(matches!(
            Procfs::open_controlled(VerificationControl::with_query_hook(
                deadline(),
                &cancel,
                &hook
            )),
            Err(ProcfsError::Cancelled)
        ));
        assert_eq!(queries.get(), stop);
        let opens = [1, 6, 10, 17, 26, 35]
            .iter()
            .filter(|point| **point <= stop)
            .count();
        assert_eq!(scope.finish().unwrap(), u64::try_from(opens).unwrap());
    }
}

#[test]
fn procfs_constructor_keeps_original_deadline_at_native_open_and_complete_closing() {
    for stop in [6, 10, 40] {
        let cancel = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        assert!(matches!(
            Procfs::open_controlled(VerificationControl::with_query_hook(
                deadline, &cancel, &hook
            )),
            Err(ProcfsError::TimedOut)
        ));
        assert_eq!(queries.get(), stop);
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        Procfs::open_controlled(VerificationControl::bounded(deadline(), &cancel)),
        Err(ProcfsError::Cancelled)
    ));
    assert!(matches!(
        Procfs::open_controlled(VerificationControl::bounded(
            Instant::now(),
            &CancellationToken::new()
        )),
        Err(ProcfsError::TimedOut)
    ));
    assert_eq!(scope.finish().unwrap(), 0);
}

#[test]
fn procfs_constructor_keeps_native_lookup_error_first_and_refuses_lookalikes_before_children() {
    let root = directory_open::ambient(Path::new("/proc/self")).unwrap().0;
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 5 {
            cancel.cancel();
        }
    };
    let scope = OpenCountScope::start().unwrap();
    assert!(
        matches!(Procfs::from_root_controlled(root, VerificationControl::with_query_hook(deadline(), &cancel, &hook)), Err(ProcfsError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
    assert_eq!(queries.get(), 5);
    assert!(cancel.is_cancelled());
    assert_eq!(scope.finish().unwrap(), 1);
    let fixture = Scratch::created("procfs-constructor-lookalike");
    std::fs::create_dir_all(fixture.join("self/fd")).unwrap();
    let root = directory_open::ambient(&fixture).unwrap().0;
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        Procfs::from_root_controlled(
            root,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(ProcfsError::Unsupported)
    ));
    assert_eq!(queries.get(), 2);
    assert_eq!(scope.finish().unwrap(), 0);
}
