use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use std::cell::Cell;

#[test]
fn procfs_controls_check_every_actual_original_directory_recheck_query() {
    let procfs = Procfs::open().unwrap();
    for cancel_at in 1_u64..=27 {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == cancel_at {
                cancel.cancel();
            }
        };
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let scope = OpenCountScope::start().unwrap();
        assert!(matches!(
            procfs.recheck_controlled(control),
            Err(ProcfsError::Cancelled)
        ));
        assert_eq!(queries.get(), cancel_at);
        let opens = [4, 13, 22]
            .iter()
            .filter(|point| **point <= cancel_at)
            .count();
        assert_eq!(scope.finish().unwrap(), u64::try_from(opens).unwrap());
    }
}

#[test]
fn procfs_controls_check_every_actual_evidence_acquisition_and_closing_query() {
    let procfs = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0_u64);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    procfs.open_evidence_controlled(control).unwrap();
    assert_eq!(queries.get(), 132);
    assert_eq!(scope.finish().unwrap(), 12);
    for cancel_at in 1_u64..=132 {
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
            procfs.open_evidence_controlled(control),
            Err(ProcfsError::Cancelled)
        ));
        assert_eq!(queries.get(), cancel_at);
    }
}

#[test]
fn procfs_controls_preserve_stream_guard_schedule_and_cover_read_and_final_kernel_checks() {
    let procfs = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0_u64);
    let checkpoints = Cell::new(0_u64);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    let entry = procfs
        .read_checked_controlled(procfs.mount, control, || {
            checkpoints.set(checkpoints.get() + 1);
            Ok(())
        })
        .unwrap();
    assert_eq!(entry.mount, procfs.mount);
    let reads = (checkpoints.get() - 3) / 2;
    assert!(reads >= 2);
    assert_eq!(checkpoints.get(), 3 + 2 * reads);
    assert_eq!(queries.get(), 200 + reads);
    assert_eq!(scope.finish().unwrap(), 18);
    for cancel_at in [133, 150, 180, 200] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let checkpoints = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == cancel_at {
                cancel.cancel();
            }
        };
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let result = procfs.read_checked_controlled(procfs.mount, control, || {
            checkpoints.set(checkpoints.get() + 1);
            Ok(())
        });
        assert!(matches!(result, Err(ProcfsError::Cancelled)));
        assert_eq!(queries.get(), cancel_at);
        if cancel_at == 133 {
            assert_eq!(checkpoints.get(), 3);
        }
    }
}

#[test]
fn procfs_controls_preserve_actual_native_io_failure_before_simultaneous_cancellation() {
    let procfs = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let hook = || cancel.cancel();
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    let result = control
        .query(|| directory_open::nofollow_child(&procfs.process, OsStr::new("missing")))
        .map_err(ProcfsError::from);
    assert!(
        matches!(result, Err(ProcfsError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
    assert!(cancel.is_cancelled());
    assert_eq!(scope.finish().unwrap(), 1);
}

#[test]
fn procfs_controls_check_original_deadline_after_actual_native_metadata_query() {
    let procfs = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
    };
    let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        procfs.recheck_controlled(control),
        Err(ProcfsError::TimedOut)
    ));
    assert_eq!(queries.get(), 1);
    assert_eq!(scope.finish().unwrap(), 0);
}

mod constructors;
