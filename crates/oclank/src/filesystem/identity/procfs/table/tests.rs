use super::*;
use std::cell::Cell;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn procfs_table_frame_closing_checks_original_route_before_releasing_complete_row() {
    let mut owner = Procfs::open().unwrap();
    owner.root = owner.process.try_clone().unwrap();
    let scope = super::super::directory_open::counter::OpenCountScope::start().unwrap();
    let frame = CheckedProcfs {
        owner: &owner,
        control: VerificationControl::unbounded(),
        synchronous: PhantomData,
    };
    assert!(matches!(frame.read(owner.mount), Err(ProcfsError::Changed)));
    assert_eq!(scope.finish().unwrap(), 1);
}

#[test]
fn procfs_table_frame_checks_original_deadline_after_opening_and_final_queries() {
    let owner = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0_u64);
    let hook = || queries.set(queries.get() + 1);
    read(
        &owner,
        owner.mount,
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
    )
    .unwrap();
    for expire_at in [1, queries.get()] {
        let deadline = Instant::now() + Duration::from_millis(100);
        let queries = Cell::new(0_u64);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == expire_at {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        assert!(matches!(
            read(
                &owner,
                owner.mount,
                VerificationControl::with_query_hook(deadline, &cancel, &hook),
            ),
            Err(ProcfsError::TimedOut)
        ));
        assert_eq!(queries.get(), expire_at);
    }
}

#[test]
fn procfs_table_frame_keeps_actual_file_open_failure_before_simultaneous_cancel() {
    let mut owner = Procfs::open().unwrap();
    owner.process = owner.root.try_clone().unwrap();
    let cancel = CancellationToken::new();
    let hook = || cancel.cancel();
    let frame = CheckedProcfs {
        owner: &owner,
        control: VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        synchronous: PhantomData,
    };
    assert!(matches!(
        frame.read(owner.mount),
        Err(ProcfsError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound
    ));
    assert!(cancel.is_cancelled());
}
