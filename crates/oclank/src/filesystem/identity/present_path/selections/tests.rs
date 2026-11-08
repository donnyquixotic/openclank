use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::io;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn queries(kernel: &Procfs, reuse: bool) -> u64 {
    let cancel = CancellationToken::new();
    let mut selections = CatalogSelections::new(kernel);
    if reuse {
        selections
            .collector(VerificationControl::bounded(deadline(), &cancel))
            .unwrap();
    }
    let n = Cell::new(0);
    let hook = || n.set(n.get() + 1);
    selections
        .collector(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &hook,
        ))
        .unwrap();
    n.get()
}

#[test]
fn catalog_root_is_lazy_and_reuses_only_the_original_selection_after_fresh_checks() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let count = OpenCountScope::start().unwrap();
    let mut selections = CatalogSelections::new(&kernel);
    assert!(std::ptr::eq(
        selections.kernel(),
        std::ptr::from_ref(&kernel)
    ));
    assert!(selections.root.is_none());
    assert_eq!(count.finish().unwrap(), 0);
    let first = selections
        .collector(VerificationControl::bounded(deadline(), &cancel))
        .unwrap();
    for _ in 0..2 {
        let count = OpenCountScope::start().unwrap();
        let next = selections
            .collector(VerificationControl::bounded(deadline(), &cancel))
            .unwrap();
        assert!(Arc::ptr_eq(&first.root, &next.root));
        assert!(Arc::ptr_eq(&next.root, &next.current));
        assert_eq!(
            count.finish().unwrap(),
            2 * first.root.local_directory_opens()
        );
    }
}

#[test]
fn catalog_root_capture_and_reuse_stop_after_every_actual_native_query() {
    let kernel = Procfs::open().unwrap();
    for reuse in [false, true] {
        for stop in 1..=queries(&kernel, reuse) {
            let cancel = CancellationToken::new();
            let mut selections = CatalogSelections::new(&kernel);
            if reuse {
                selections
                    .collector(VerificationControl::bounded(deadline(), &cancel))
                    .unwrap();
            }
            let n = Cell::new(0);
            let hook = || {
                n.set(n.get() + 1);
                if n.get() == stop {
                    cancel.cancel();
                }
            };
            assert!(matches!(
                selections.collector(VerificationControl::with_query_hook(
                    deadline(),
                    &cancel,
                    &hook
                )),
                Err(PresentPathError::Entry(EntryError::Cancelled))
            ));
            assert_eq!(n.get(), stop);
            assert_eq!(selections.root.is_some(), reuse);
        }
    }
}

#[test]
fn catalog_root_reuse_refuses_replacement_without_adopting_a_new_original() {
    let scratch = Scratch::created("catalog-root-replacement");
    let path = scratch.join("original");
    fs::create_dir(&path).unwrap();
    let root = NativeDirectory::open(&path).unwrap();
    let kernel = Procfs::open().unwrap();
    let mut selections = CatalogSelections::new(&kernel);
    selections.root = Some(Arc::clone(&root));
    fs::rename(&path, scratch.join("retired")).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(matches!(
        selections.collector(VerificationControl::unbounded()),
        Err(PresentPathError::Entry(EntryError::Changed))
    ));
    assert!(Arc::ptr_eq(selections.root.as_ref().unwrap(), &root));
}

#[test]
fn catalog_root_reuse_keeps_real_native_lookup_failure_before_simultaneous_cancel() {
    let scratch = Scratch::created("catalog-root-native-error");
    let path = scratch.join("original");
    fs::create_dir(&path).unwrap();
    let root = NativeDirectory::open(&path).unwrap();
    let kernel = Procfs::open().unwrap();
    let mut selections = CatalogSelections::new(&kernel);
    selections.root = Some(root);
    fs::remove_dir(&path).unwrap();
    let cancel = CancellationToken::new();
    let n = Cell::new(0);
    let hook = || {
        n.set(n.get() + 1);
        if n.get()
            == if crate::filesystem::identity::native::fixture_metadata_enabled() {
                3
            } else {
                1
            }
        {
            cancel.cancel();
        }
    };
    assert!(matches!(
        selections.collector(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &hook
        )),
        Err(PresentPathError::Entry(EntryError::Io(
            io::ErrorKind::NotFound
        )))
    ));
    assert_eq!(
        n.get(),
        if crate::filesystem::identity::native::fixture_metadata_enabled() {
            3
        } else {
            1
        }
    );
}

#[test]
fn catalog_root_checks_original_deadline_at_first_and_final_capture_and_reuse_queries() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for reuse in [false, true] {
        for stop in [1, queries(&kernel, reuse)] {
            let mut selections = CatalogSelections::new(&kernel);
            if reuse {
                selections
                    .collector(VerificationControl::bounded(deadline(), &cancel))
                    .unwrap();
            }
            let end = Instant::now() + Duration::from_millis(100);
            let n = Cell::new(0);
            let hook = || {
                n.set(n.get() + 1);
                if n.get() == stop {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                }
            };
            assert!(matches!(
                selections.collector(VerificationControl::with_query_hook(end, &cancel, &hook)),
                Err(PresentPathError::Entry(EntryError::TimedOut))
            ));
            assert_eq!(n.get(), stop);
            assert_eq!(selections.root.is_some(), reuse);
        }
    }
}
