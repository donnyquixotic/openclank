use crate::filesystem::identity::native::{fixture_local_opens, fixture_local_queries};
fn local_queries() -> u64 {
    u64::try_from(fixture_local_queries()).unwrap()
}
fn local_opens() -> u64 {
    u64::try_from(fixture_local_opens()).unwrap()
}
use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use std::cell::Cell;

#[test]
fn missing_selection_controls_cover_every_native_query_before_observing_absence() {
    let scratch = Scratch::created("missing-selection-controls");
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0_u64);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    let selected = parent
        .select_missing_entry_controlled(OsStr::new("missing"), control)
        .unwrap();
    assert_eq!(selected.name(), "missing");
    assert_eq!(queries.get(), (6 * local_queries() + 2));
    assert_eq!(scope.finish().unwrap(), (6 * local_opens()));
    for cancel_at in 1_u64..=(6 * local_queries() + 2) {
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
            parent.select_missing_entry_controlled(OsStr::new("missing"), control),
            Err(EntryError::Cancelled)
        ));
        assert_eq!(queries.get(), cancel_at);
    }
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        parent.select_missing_entry(OsStr::new("missing"), Instant::now(), &cancel),
        Err(EntryError::TimedOut)
    ));
    cancel.cancel();
    assert!(matches!(
        parent.select_missing_entry(OsStr::new("missing"), deadline(), &cancel),
        Err(EntryError::Cancelled)
    ));
    assert_eq!(scope.finish().unwrap(), 0);
}

#[test]
fn missing_recheck_controls_cover_both_queries_and_preserve_the_callback_cut() {
    let scratch = Scratch::created("missing-recheck-controls");
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let selected = parent
        .select_missing_entry(OsStr::new("missing"), deadline(), &CancellationToken::new())
        .unwrap();
    for cancel_at in 1_u64..=(6 * local_queries() + 2) {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == cancel_at {
                cancel.cancel();
            }
        };
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        assert_eq!(
            selected.recheck_controlled(control, || {
                assert_eq!(queries.get(), (2 * local_queries() + 1));
                Ok(())
            }),
            Err(EntryError::Cancelled)
        );
        assert_eq!(queries.get(), cancel_at);
    }
    for fails in [false, true] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || queries.set(queries.get() + 1);
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let result = selected.recheck_controlled(control, || {
            assert_eq!(queries.get(), (2 * local_queries() + 1));
            cancel.cancel();
            if fails {
                Err(EntryError::Io(io::ErrorKind::PermissionDenied))
            } else {
                Ok(())
            }
        });
        let expected = if fails {
            EntryError::Io(io::ErrorKind::PermissionDenied)
        } else {
            EntryError::Cancelled
        };
        assert_eq!(result, Err(expected));
        assert_eq!(queries.get(), (2 * local_queries() + 1));
    }
}

#[test]
fn missing_controls_reject_expiry_after_the_actual_second_absence_query() {
    let scratch = Scratch::created("missing-controls-deadline");
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0_u64);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == (4 * local_queries() + 2) {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        parent.select_missing_entry_controlled(OsStr::new("missing"), control),
        Err(EntryError::TimedOut)
    ));
    assert_eq!(queries.get(), (4 * local_queries() + 2));
    assert_eq!(scope.finish().unwrap(), 4 * local_opens());
}

#[test]
fn missing_controls_keep_actual_present_and_native_io_failures_before_cancellation() {
    let scratch = Scratch::created("missing-controls-errors");
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let selected = parent
        .select_missing_entry(OsStr::new("present"), deadline(), &CancellationToken::new())
        .unwrap();
    fs::write(scratch.join("present"), b"unread fixture").unwrap();
    let over_component = "x".repeat(300);
    for present in [false, true] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == (2 * local_queries() + 1) {
                cancel.cancel();
            }
        };
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let result = if present {
            selected.recheck_controlled(control, || panic!("present child reached callback"))
        } else {
            parent
                .select_missing_entry_controlled(OsStr::new(&over_component), control)
                .map(|_| ())
        };
        let expected = if present {
            EntryError::Changed
        } else {
            EntryError::Io(io::Error::from(rustix::io::Errno::NAMETOOLONG).kind())
        };
        assert_eq!(result, Err(expected));
        assert!(cancel.is_cancelled());
        assert_eq!(queries.get(), (2 * local_queries() + 1));
    }
}
