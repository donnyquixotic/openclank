use super::*;
use std::cell::Cell;

#[test]
fn mount_observation_controls_local_queries_and_preserves_constructor_error_routes() {
    let root = DirectoryIdentity::open(Path::new("/")).unwrap();
    let Some(_baseline) = observed(&root) else {
        return;
    };
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let deadline = deadline();
    MountAncestors::observe_controlled(
        Arc::clone(&root),
        deadline,
        &cancel,
        VerificationControl::with_query_hook(deadline, &cancel, &hook),
    )
    .unwrap();
    assert_eq!(queries.get(), 304);
    for stop in 1..=304 {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let result = MountAncestors::observe_controlled(
            Arc::clone(&root),
            deadline,
            &cancel,
            VerificationControl::with_query_hook(deadline, &cancel, &hook),
        );
        if (41..=80).contains(&stop) {
            assert!(matches!(
                result,
                Err(MountAncestorError::Kernel(ProcfsError::Cancelled))
            ));
        } else {
            assert!(matches!(result, Err(MountAncestorError::Cancelled)));
        }
        assert_eq!(queries.get(), stop);
    }
    for stop in [86, 304] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let deadline = Instant::now() + Duration::from_secs(1);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        assert!(matches!(
            MountAncestors::observe_controlled(
                Arc::clone(&root),
                deadline,
                &cancel,
                VerificationControl::with_query_hook(deadline, &cancel, &hook)
            ),
            Err(MountAncestorError::TimedOut)
        ));
        assert_eq!(queries.get(), stop);
    }
}
