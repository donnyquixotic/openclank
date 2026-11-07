use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use std::cell::Cell;

#[test]
fn procfs_table_frame_rechecks_original_directories_twice_and_opens_fresh_views() {
    let procfs = Procfs::open().unwrap();
    for _ in 0..2 {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || queries.set(queries.get() + 1);
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let checkpoints = Cell::new(0_u64);
        procfs
            .read_checked_controlled(procfs.mount, control, || {
                checkpoints.set(checkpoints.get() + 1);
                Ok(())
            })
            .unwrap();
        let reads = (checkpoints.get() - 3) / 2;
        assert_eq!(queries.replace(0), 200 + reads);
        let scope = OpenCountScope::start().unwrap();
        let entry = super::super::table::read(&procfs, procfs.mount, control).unwrap();
        assert_eq!(entry.mount, procfs.mount);
        assert_eq!(queries.get(), 92 + reads);
        assert_eq!(scope.finish().unwrap(), 6);
    }
}

#[test]
fn procfs_table_frame_stops_after_every_actual_query_without_releasing_a_row() {
    let procfs = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0_u64);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    super::super::table::read(&procfs, procfs.mount, control).unwrap();
    let total = queries.get();
    assert!(total >= 94);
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
            super::super::table::read(&procfs, procfs.mount, control),
            Err(ProcfsError::Cancelled)
        ));
        assert_eq!(queries.get(), cancel_at);
    }
}

#[test]
fn procfs_table_frame_refuses_other_original_objects_before_file_selection() {
    for index in 0..3 {
        let mut procfs = Procfs::open().unwrap();
        match index {
            0 => procfs.root = procfs.process.try_clone().unwrap(),
            1 => procfs.process = procfs.descriptors.try_clone().unwrap(),
            2 => procfs.descriptors = procfs.process.try_clone().unwrap(),
            _ => unreachable!(),
        }
        let scope = OpenCountScope::start().unwrap();
        assert!(matches!(
            procfs.read_table(procfs.mount, deadline(), &CancellationToken::new()),
            Err(ProcfsError::Changed)
        ));
        assert_eq!(scope.finish().unwrap(), index + 1);
    }
}

#[test]
fn procfs_table_file_checks_keep_held_pair_and_current_named_file_distinct() {
    let procfs = Procfs::open().unwrap();
    let control = VerificationControl::unbounded();
    for replace_metadata in [false, true] {
        let mut source = procfs
            .reopen_evidence(procfs.select_evidence(control).unwrap(), control)
            .unwrap();
        let other = rustix::fs::openat(
            &procfs.process,
            "status",
            OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();
        if replace_metadata {
            source.metadata = other;
        } else {
            source.readable = File::from(other);
        }
        assert!(matches!(
            procfs.recheck_file(&source, control),
            Err(ProcfsError::Changed)
        ));
    }
    let metadata = rustix::fs::openat(
        &procfs.process,
        "status",
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    let source = procfs.reopen_evidence(metadata, control).unwrap();
    same_object(&source.metadata, &source.readable).unwrap();
    assert!(matches!(
        procfs.recheck_file(&source, control),
        Err(ProcfsError::Changed)
    ));
}
