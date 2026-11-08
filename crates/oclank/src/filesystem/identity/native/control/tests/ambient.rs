use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use std::cell::Cell;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn ambient_constructor_controls_each_actual_query_and_keeps_default_capture() {
    let scratch = Scratch::created("ambient-constructor-controls");
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let scope = OpenCountScope::start().unwrap();
    let selected = NativeDirectory::open_controlled(
        &scratch,
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
    )
    .unwrap();
    assert_eq!(
        queries.get(),
        6 + 2 * usize::from(super::super::super::fixture_metadata_enabled())
    );
    assert_eq!(scope.finish().unwrap(), 2);
    selected.recheck().unwrap();
    let scope = OpenCountScope::start().unwrap();
    NativeDirectory::open(&scratch).unwrap();
    assert_eq!(scope.finish().unwrap(), 2);
    for stop in 1..=6 + 2 * usize::from(super::super::super::fixture_metadata_enabled()) {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        let scope = OpenCountScope::start().unwrap();
        assert!(matches!(
            NativeDirectory::open_controlled(
                &scratch,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook)
            ),
            Err(IdentityError::Verification(VerificationError::Cancelled))
        ));
        assert_eq!(queries.get(), stop);
        assert_eq!(scope.finish().unwrap(), if stop < 3 { 1 } else { 2 });
    }
}

#[test]
fn ambient_constructor_keeps_original_deadline_native_error_and_preempted_zero_io() {
    let scratch = Scratch::created("ambient-constructor-errors");
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 6 {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    assert!(matches!(
        NativeDirectory::open_controlled(
            &scratch,
            VerificationControl::with_query_hook(deadline, &cancel, &hook)
        ),
        Err(IdentityError::Verification(VerificationError::TimedOut))
    ));
    assert_eq!(queries.get(), 6);
    let cancel = CancellationToken::new();
    let hook = || cancel.cancel();
    let scope = OpenCountScope::start().unwrap();
    assert!(
        matches!(NativeDirectory::open_controlled(&scratch.join("missing"), VerificationControl::with_query_hook(Instant::now() + Duration::from_secs(10), &cancel, &hook)), Err(IdentityError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
    assert!(cancel.is_cancelled());
    assert_eq!(scope.finish().unwrap(), 1);
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        NativeDirectory::open_controlled(&scratch, VerificationControl::bounded(deadline, &cancel)),
        Err(IdentityError::Verification(VerificationError::Cancelled))
    ));
    assert!(matches!(
        NativeDirectory::open_controlled(
            &scratch,
            VerificationControl::bounded(Instant::now(), &CancellationToken::new())
        ),
        Err(IdentityError::Verification(VerificationError::TimedOut))
    ));
    assert_eq!(scope.finish().unwrap(), 0);
}

#[test]
fn ambient_constructor_refuses_a_replacement_between_original_name_and_canonical_open() {
    let scratch = Scratch::created("ambient-constructor-replacement");
    fs::create_dir(scratch.join("target")).unwrap();
    symlink("target", scratch.join("alias")).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 2 {
            fs::rename(scratch.join("target"), scratch.join("retired")).unwrap();
            fs::create_dir(scratch.join("target")).unwrap();
        }
    };
    assert!(matches!(
        NativeDirectory::open_controlled(
            &scratch.join("alias"),
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(IdentityError::Changed)
    ));
    assert_eq!(queries.get(), 6);
}
