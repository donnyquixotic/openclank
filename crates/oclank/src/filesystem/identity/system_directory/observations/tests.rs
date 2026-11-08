use super::*;
use crate::filesystem::identity::native::graph;
use std::cell::Cell;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn root() -> Arc<NativeDirectory> {
    NativeDirectory::open(Path::new("/")).unwrap()
}
fn queries(directory: &Arc<NativeDirectory>, reuse: bool) -> u64 {
    let mut pool = SystemDirectoryObservations::new();
    if reuse {
        pool.observe(Arc::clone(directory), VerificationControl::unbounded())
            .unwrap();
    }
    let cancel = CancellationToken::new();
    let count = Cell::new(0);
    let hook = || count.set(count.get() + 1);
    pool.observe(
        Arc::clone(directory),
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
    )
    .unwrap();
    count.get()
}

#[test]
fn original_system_stamps_share_exact_selections_and_retain_their_originals() {
    let directory = root();
    let other = root();
    let weak = Arc::downgrade(&directory);
    let mut pool = SystemDirectoryObservations::new();
    let first = pool
        .observe(Arc::clone(&directory), VerificationControl::unbounded())
        .unwrap();
    let second = pool
        .observe(Arc::clone(&directory), VerificationControl::unbounded())
        .unwrap();
    let independent = pool
        .observe(other, VerificationControl::unbounded())
        .unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert!(!Arc::ptr_eq(&first, &independent));
    assert_eq!(
        first.original_directory().canonical_path(),
        independent.original_directory().canonical_path()
    );
    assert_eq!(pool.originals.len(), 2);
    drop(directory);
    drop(first);
    drop(second);
    assert!(weak.upgrade().is_some());
    drop(pool);
    assert!(weak.upgrade().is_none());
}

#[test]
fn original_system_stamps_never_refresh_a_changed_captured_full_stat_or_mount() {
    let directory = root();
    for change in 0..8 {
        let mut captured = SystemDirectoryMetadata::observe_controlled_with(
            Arc::clone(&directory),
            VerificationControl::unbounded(),
            || {},
        )
        .unwrap();
        match change {
            0 => captured.metadata.st_uid ^= 1,
            1 => captured.metadata.st_gid ^= 1,
            2 => captured.metadata.st_mode ^= 0o100,
            3 => captured.metadata.st_nlink += 1,
            4 => captured.metadata.st_size += 1,
            5 => captured.metadata.st_mtime_nsec ^= 1,
            6 => captured.metadata.st_ctime_nsec ^= 1,
            7 => captured.mount.id ^= 1,
            _ => unreachable!(),
        }
        let captured = Arc::new(captured);
        let mut pool = SystemDirectoryObservations {
            originals: vec![Arc::clone(&captured)],
        };
        directory.recheck().unwrap();
        assert!(matches!(
            pool.observe(Arc::clone(&directory), VerificationControl::unbounded()),
            Err(SystemDirectoryError::Changed)
        ));
        assert!(Arc::ptr_eq(&pool.originals[0], &captured));
    }
}

#[test]
fn original_system_stamp_capture_preserves_real_native_error_before_cancel() {
    let scratch = crate::fixture::Scratch::created("system-stamp-native-error");
    std::fs::create_dir(scratch.join("child")).unwrap();
    let directory = NativeDirectory::open(&scratch.join("child")).unwrap();
    std::fs::remove_dir(scratch.join("child")).unwrap();
    let mut pool = SystemDirectoryObservations::new();
    let cancel = CancellationToken::new();
    let count = Cell::new(0);
    let failed_query = if directory.local_directory_opens() == 0 {
        3
    } else {
        1
    };
    let hook = || {
        count.set(count.get() + 1);
        if count.get() == failed_query {
            cancel.cancel();
        }
    };
    assert!(matches!(
        pool.observe(
            directory,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(SystemDirectoryError::Entry(
            crate::filesystem::identity::entry::EntryError::Io(std::io::ErrorKind::NotFound)
        ))
    ));
    assert_eq!(
        count.get(),
        if crate::filesystem::identity::native::fixture_metadata_enabled() {
            3
        } else {
            1
        }
    );
    assert!(pool.originals.is_empty());
}

#[test]
fn original_system_stamps_stop_after_every_actual_capture_and_reuse_query() {
    let directory = root();
    for reuse in [false, true] {
        for stop in 1..=queries(&directory, reuse) {
            let mut pool = SystemDirectoryObservations::new();
            if reuse {
                pool.observe(Arc::clone(&directory), VerificationControl::unbounded())
                    .unwrap();
            }
            let cancel = CancellationToken::new();
            let count = Cell::new(0);
            let hook = || {
                count.set(count.get() + 1);
                if count.get() == stop {
                    cancel.cancel();
                }
            };
            assert!(matches!(
                pool.observe(
                    Arc::clone(&directory),
                    VerificationControl::with_query_hook(deadline(), &cancel, &hook)
                ),
                Err(SystemDirectoryError::Cancelled)
            ));
            assert_eq!(count.get(), stop);
            assert_eq!(pool.originals.len(), usize::from(reuse));
        }
    }
}

#[test]
fn original_system_stamps_keep_deadlines_at_first_and_final_capture_and_reuse_queries() {
    let directory = root();
    let cancel = CancellationToken::new();
    for reuse in [false, true] {
        for stop in [1, queries(&directory, reuse)] {
            let mut pool = SystemDirectoryObservations::new();
            if reuse {
                pool.observe(Arc::clone(&directory), VerificationControl::unbounded())
                    .unwrap();
            }
            let end = Instant::now() + Duration::from_millis(100);
            let count = Cell::new(0);
            let hook = || {
                count.set(count.get() + 1);
                if count.get() == stop {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                }
            };
            assert!(matches!(
                pool.observe(
                    Arc::clone(&directory),
                    VerificationControl::with_query_hook(end, &cancel, &hook)
                ),
                Err(SystemDirectoryError::TimedOut)
            ));
            assert_eq!(count.get(), stop);
        }
    }
}

#[test]
fn original_system_stamp_reuse_keeps_both_native_sweeps_and_both_profile_fact_passes() {
    let directory = root();
    let cancel = CancellationToken::new();
    let native = Cell::new(0);
    let hook = || native.set(native.get() + 1);
    graph::verify_controlled(
        &directory,
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        |checked| checked.checkpoint(),
    )
    .unwrap();
    let selected =
        SystemDirectoryMetadata::observe(Arc::clone(&directory), deadline(), &cancel).unwrap();
    let local = Cell::new(0);
    let hook = || local.set(local.get() + 1);
    graph::verify_controlled(
        &directory,
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        |checked| selected.recheck_within(&checked),
    )
    .unwrap();
    let facts = local.get() - native.get();
    assert_eq!(queries(&directory, true), native.get() + 2 * facts);
    assert_eq!(queries(&directory, false), 2 * native.get() + 3 * facts);
}
