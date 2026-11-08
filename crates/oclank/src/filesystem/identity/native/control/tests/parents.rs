use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
    fixture_metadata_enabled,
};
use std::cell::Cell;
use std::path::Path;
use std::sync::Arc;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn physical_parent_controls_keep_original_selections_and_cover_every_native_query() {
    let scratch = Scratch::created("physical-parent-controls");
    std::fs::create_dir(scratch.join("child")).unwrap();
    let original = NativeDirectory::open(scratch.as_ref()).unwrap();
    let ambient = NativeDirectory::open(&scratch.join("child")).unwrap();
    let retained = original.open_child(std::ffi::OsStr::new("child")).unwrap();
    let root = NativeDirectory::open(Path::new("/")).unwrap();
    for (directory, expected, total, opens) in [
        (
            &ambient,
            Some(scratch.as_ref()),
            u64::try_from(10 * native_queries() + 6 + 2 * usize::from(fixture_metadata_enabled()))
                .unwrap(),
            u64::try_from(10 * native_opens() + 2).unwrap(),
        ),
        (
            &retained,
            Some(scratch.as_ref()),
            u64::try_from(10 * native_queries()).unwrap(),
            u64::try_from(10 * native_opens()).unwrap(),
        ),
        (
            &root,
            None,
            u64::try_from(2 * native_queries()).unwrap(),
            u64::try_from(2 * native_opens()).unwrap(),
        ),
    ] {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || queries.set(queries.get() + 1);
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let scope = OpenCountScope::start().unwrap();
        let selected = directory.parent_controlled(control).unwrap();
        assert_eq!(
            selected.as_ref().map(|parent| parent.canonical_path()),
            expected
        );
        assert_eq!(queries.get(), total);
        assert_eq!(scope.finish().unwrap(), opens);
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
                directory.parent_controlled(control),
                Err(IdentityError::Verification(VerificationError::Cancelled))
            ));
            assert_eq!(queries.get(), cancel_at);
        }
    }
    let selected = retained.parent().unwrap().unwrap();
    assert!(Arc::ptr_eq(&selected, &original));
    let selected = ambient.parent().unwrap().unwrap();
    assert!(!Arc::ptr_eq(&selected, &original));
}

#[test]
fn physical_parent_controls_expire_after_actual_parent_selection_before_binding() {
    let scratch = Scratch::created("physical-parent-deadline");
    std::fs::create_dir(scratch.join("child")).unwrap();
    let child = NativeDirectory::open(&scratch.join("child")).unwrap();
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 2 * native_queries() + 1 {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        child.parent_controlled(control),
        Err(IdentityError::Verification(VerificationError::TimedOut))
    ));
    assert_eq!(queries.get(), 2 * native_queries() + 1);
    assert_eq!(
        scope.finish().unwrap(),
        u64::try_from(2 * native_opens() + 1).unwrap()
    );
}

#[test]
fn physical_parent_controls_preserve_actual_original_lookup_error_before_cancellation() {
    let scratch = Scratch::created("physical-parent-error");
    std::fs::create_dir(scratch.join("child")).unwrap();
    let child = NativeDirectory::open(&scratch.join("child")).unwrap();
    std::fs::remove_dir(scratch.join("child")).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == if fixture_metadata_enabled() { 3 } else { 1 } {
            cancel.cancel();
        }
    };
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    assert!(
        matches!(child.parent_controlled(control), Err(IdentityError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
    assert_eq!(
        queries.get(),
        if fixture_metadata_enabled() { 3 } else { 1 }
    );
    assert!(cancel.is_cancelled());
    assert_eq!(
        scope.finish().unwrap(),
        u64::from(!fixture_metadata_enabled())
    );
}
