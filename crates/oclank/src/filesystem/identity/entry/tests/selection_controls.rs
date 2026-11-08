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
fn entry_selection_controls_cover_every_native_query_before_returning_an_original() {
    let scratch = Scratch::created("entry-selection-controls");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0_u64);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    let selected = parent
        .select_entry_controlled(OsStr::new("file"), &kernel, control)
        .unwrap();
    assert_eq!(selected.entry_path(), scratch.join("file"));
    assert_eq!(queries.get(), (6 * local_queries() + 171));
    assert_eq!(scope.finish().unwrap(), (6 * local_opens() + 18));
    for cancel_at in 1_u64..=(6 * local_queries() + 171) {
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
            parent.select_entry_controlled(OsStr::new("file"), &kernel, control),
            Err(EntryError::Cancelled)
        ));
        assert_eq!(queries.get(), cancel_at);
    }
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        parent.select_entry(OsStr::new("file"), &kernel, Instant::now(), &cancel),
        Err(EntryError::TimedOut)
    ));
    cancel.cancel();
    assert!(matches!(
        parent.select_entry(OsStr::new("file"), &kernel, deadline(), &cancel),
        Err(EntryError::Cancelled)
    ));
    assert_eq!(scope.finish().unwrap(), 0);
}

#[test]
fn entry_selection_controls_preserve_actual_initial_missing_error_before_cancellation() {
    let scratch = Scratch::created("entry-selection-missing");
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0_u64);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == (2 * local_queries() + 1) {
            cancel.cancel();
        }
    };
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    assert!(matches!(
        parent.select_entry_controlled(OsStr::new("missing"), &kernel, control),
        Err(EntryError::ChildMissing)
    ));
    assert!(cancel.is_cancelled());
    assert_eq!(queries.get(), (2 * local_queries() + 1));
}

#[test]
fn entry_selection_controls_expire_original_deadline_after_actual_metadata_capture() {
    let scratch = Scratch::created("entry-selection-deadline");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0_u64);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == (2 * local_queries() + 2) {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        parent.select_entry_controlled(OsStr::new("file"), &kernel, control),
        Err(EntryError::TimedOut)
    ));
    assert_eq!(queries.get(), (2 * local_queries() + 2));
    assert_eq!(scope.finish().unwrap(), 2 * local_opens());
}
