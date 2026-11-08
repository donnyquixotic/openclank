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
fn entry_recheck_controls_bracket_every_original_parent_entry_and_kernel_query() {
    let scratch = Scratch::created("entry-recheck-controls");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    let queries = Cell::new(0_u64);
    let callback_at = Cell::new(0_u64);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    selected
        .recheck_controlled(
            control,
            || open_entry(&parent, OsStr::new("file")),
            || {
                callback_at.set(queries.get());
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(queries.get(), (4 * local_queries() + 169));
    assert_eq!(callback_at.get(), (2 * local_queries() + 113));
    assert_eq!(scope.finish().unwrap(), (4 * local_opens() + 18));
    for cancel_at in 1_u64..=(4 * local_queries() + 169) {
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
            selected.recheck_controlled(
                control,
                || open_entry(&parent, OsStr::new("file")),
                || Ok(())
            ),
            Err(EntryError::Cancelled)
        );
        assert_eq!(queries.get(), cancel_at);
    }
    let scope = OpenCountScope::start().unwrap();
    assert_eq!(
        selected.recheck(Instant::now(), &cancel),
        Err(EntryError::TimedOut)
    );
    cancel.cancel();
    assert_eq!(
        selected.recheck(deadline(), &cancel),
        Err(EntryError::Cancelled)
    );
    assert_eq!(scope.finish().unwrap(), 0);
}

#[test]
fn entry_recheck_controls_expire_original_deadline_after_actual_named_lookup() {
    let scratch = Scratch::created("entry-recheck-deadline");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0_u64);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == (2 * local_queries() + 57) {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
    assert_eq!(
        selected.recheck_controlled(
            control,
            || open_entry(&parent, OsStr::new("file")),
            || panic!("expired named lookup reached callback")
        ),
        Err(EntryError::TimedOut)
    );
    assert_eq!(queries.get(), (2 * local_queries() + 57));
}

#[test]
fn entry_recheck_controls_keep_actual_missing_lookup_classification_before_cancellation() {
    let scratch = Scratch::created("entry-recheck-missing");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    let queries = Cell::new(0_u64);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == (2 * local_queries() + 57) {
            cancel.cancel();
        }
    };
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    assert_eq!(
        selected.recheck_controlled(
            control,
            || open_entry(&parent, OsStr::new("missing")),
            || panic!("failed lookup reached callback")
        ),
        Err(EntryError::Changed)
    );
    assert!(cancel.is_cancelled());
    assert_eq!(queries.get(), (2 * local_queries() + 57));
}

#[test]
fn entry_recheck_controls_preserve_callback_cut_and_failure_priority() {
    let scratch = Scratch::created("entry-recheck-callback");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    for fails in [false, true] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || queries.set(queries.get() + 1);
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let result = selected.recheck_controlled(
            control,
            || open_entry(&parent, OsStr::new("file")),
            || {
                assert_eq!(queries.get(), (2 * local_queries() + 113));
                cancel.cancel();
                if fails {
                    Err(EntryError::Io(io::ErrorKind::PermissionDenied))
                } else {
                    Ok(())
                }
            },
        );
        let expected = if fails {
            EntryError::Io(io::ErrorKind::PermissionDenied)
        } else {
            EntryError::Cancelled
        };
        assert_eq!(result, Err(expected));
        assert_eq!(queries.get(), (2 * local_queries() + 113));
    }
}
