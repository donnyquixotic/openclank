use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use std::cell::Cell;

#[test]
fn directory_child_construction_controls_cover_original_selection_and_anchor_queries() {
    let scratch = Scratch::created("directory-child-controls");
    fs::create_dir(scratch.join("child")).unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0_u64);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    let child = parent
        .open_child_controlled(OsStr::new("child"), control)
        .unwrap();
    assert_eq!(child.canonical_path(), scratch.join("child"));
    assert_eq!(queries.get(), 22);
    assert_eq!(scope.finish().unwrap(), 6);
    for cancel_at in 1_u64..=22 {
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
            parent.open_child_controlled(OsStr::new("child"), control),
            Err(IdentityError::Verification(
                super::super::super::VerificationError::Cancelled
            ))
        ));
        assert_eq!(queries.get(), cancel_at);
    }
}

#[test]
fn directory_continuation_controls_cover_all_original_rechecks_and_child_construction() {
    let scratch = Scratch::created("directory-continuation-controls");
    fs::create_dir(scratch.join("child")).unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("child"), &kernel, deadline(), &cancel)
        .unwrap();
    let queries = Cell::new(0_u64);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    let directory = selected.open_directory_controlled(control).unwrap();
    assert_eq!(directory.canonical_path(), scratch.join("child"));
    assert_eq!(queries.get(), 512);
    assert_eq!(scope.finish().unwrap(), 72);
    for cancel_at in 1_u64..=512 {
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
            selected.open_directory_controlled(control),
            Err(EntryError::Cancelled)
        ));
        assert_eq!(queries.get(), cancel_at);
    }
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        selected.open_directory(Instant::now(), &cancel),
        Err(EntryError::TimedOut)
    ));
    cancel.cancel();
    assert!(matches!(
        selected.open_directory(deadline(), &cancel),
        Err(EntryError::Cancelled)
    ));
    assert_eq!(scope.finish().unwrap(), 0);
}

#[test]
fn directory_continuation_controls_expire_original_deadline_after_actual_child_open() {
    let scratch = Scratch::created("directory-continuation-deadline");
    fs::create_dir(scratch.join("child")).unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("child"), &kernel, deadline(), &cancel)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0_u64);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 202 {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        selected.open_directory_controlled(control),
        Err(EntryError::TimedOut)
    ));
    assert_eq!(queries.get(), 202);
    assert_eq!(scope.finish().unwrap(), 27);
}

#[test]
fn directory_continuation_controls_keep_actual_child_open_failure_before_cancellation() {
    let scratch = Scratch::created("directory-continuation-error");
    fs::create_dir(scratch.join("child")).unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("child"), &kernel, deadline(), &cancel)
        .unwrap();
    let queries = Cell::new(0_u64);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 202 {
            cancel.cancel();
        }
    };
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    assert!(matches!(
        selected.open_directory_with_selection(control, || Ok(
            parent.open_child_controlled(OsStr::new("missing"), control)?
        )),
        Err(EntryError::Io(io::ErrorKind::NotFound))
    ));
    assert!(cancel.is_cancelled());
    assert_eq!(queries.get(), 202);
}
