use super::*;

#[test]
fn selected_regular_stamp_controls_keep_existing_cancellation_and_timeout_routes() {
    let fixture = Fixture::new("repo", "repo").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        assert_ne!(
            std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").as_deref(),
            Some(OsStr::new("1"))
        );
        return;
    };
    let worktree = Path::new(fixture.discovery.worktree().recorded_path());
    fs::write(worktree.join("file"), b"unread fixture").unwrap();
    let cancel = CancellationToken::new();
    let directory = root.directory(deadline(), &cancel).unwrap();
    let file = selected(
        directory
            .select_regular(OsStr::new("file"), deadline(), &cancel)
            .unwrap(),
    )
    .unwrap();
    for cancel_at in 1..=4 {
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
            file.require_stamp(file.metadata(), control),
            Err(SelectionError::Context(ContextError::Cancelled))
        ));
        assert_eq!(queries.get(), cancel_at);
    }
    assert!(matches!(
        file.require_stamp(
            file.metadata(),
            VerificationControl::bounded(Instant::now(), &cancel)
        ),
        Err(SelectionError::Context(ContextError::TimedOut))
    ));
}
