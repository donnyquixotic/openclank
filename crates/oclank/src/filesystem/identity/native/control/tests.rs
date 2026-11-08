use super::*;
use crate::filesystem::identity::native::NativeDirectory;
use crate::fixture::Scratch;
use std::time::Duration;

#[test]
fn native_control_retains_actual_inputs_preempts_queries_and_preserves_uncontrolled_checks() {
    let scratch = Scratch::created("native-control-inputs");
    let root = NativeDirectory::open(&scratch).unwrap();
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    let control = VerificationControl::bounded(deadline, &cancel);
    root.recheck_controlled(control).unwrap();
    cancel.cancel();
    #[cfg(target_os = "linux")]
    let scope =
        crate::filesystem::identity::directory_open::counter::OpenCountScope::start().unwrap();
    assert!(matches!(
        root.recheck_controlled(control),
        Err(IdentityError::Verification(VerificationError::Cancelled))
    ));
    let queried = std::cell::Cell::new(false);
    let result = control.query(|| {
        queried.set(true);
        root.directory().0.dir_metadata()
    });
    assert!(matches!(
        result,
        Err(IdentityError::Verification(VerificationError::Cancelled))
    ));
    assert!(!queried.get());
    let fresh = CancellationToken::new();
    assert!(matches!(
        root.recheck_controlled(VerificationControl::bounded(Instant::now(), &fresh)),
        Err(IdentityError::Verification(VerificationError::TimedOut))
    ));
    assert!(matches!(
        root.recheck_controlled(VerificationControl::bounded(Instant::now(), &cancel)),
        Err(IdentityError::Verification(VerificationError::Cancelled))
    ));
    #[cfg(target_os = "linux")]
    assert_eq!(scope.finish().unwrap(), 0);
    root.recheck().unwrap();
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::filesystem::identity::directory_open::{self, counter::OpenCountScope};
    use std::cell::Cell;
    use std::fs;

    #[test]
    fn native_control_stops_after_each_actual_open_name_and_metadata_query_on_both_sweeps() {
        let scratch = Scratch::created("native-control-each-query");
        let root = NativeDirectory::open(&scratch).unwrap();
        for cancel_at in 1_u64..=2 * root.local_query_count() {
            let cancel = CancellationToken::new();
            let queries = Cell::new(0_u64);
            let hook = || {
                queries.set(queries.get() + 1);
                if queries.get() == cancel_at {
                    cancel.cancel();
                }
            };
            let control = VerificationControl::with_query_hook(
                Instant::now() + Duration::from_secs(30),
                &cancel,
                &hook,
            );
            let scope = OpenCountScope::start().unwrap();
            assert!(matches!(
                root.recheck_controlled(control),
                Err(IdentityError::Verification(VerificationError::Cancelled))
            ));
            assert_eq!(queries.get(), cancel_at);
            assert_eq!(
                scope.finish().unwrap(),
                if root.local_directory_opens() == 0 {
                    0
                } else {
                    (cancel_at - 1) / 4 + 1
                }
            );
        }
    }

    #[test]
    fn native_control_does_not_release_an_opened_handle_after_query_cancellation() {
        let scratch = Scratch::created("native-control-result");
        let cancel = CancellationToken::new();
        let hook = || cancel.cancel();
        let control = VerificationControl::with_query_hook(
            Instant::now() + Duration::from_secs(30),
            &cancel,
            &hook,
        );
        let scope = OpenCountScope::start().unwrap();
        let result = control.query(|| directory_open::ambient(&scratch));
        assert!(matches!(
            result,
            Err(IdentityError::Verification(VerificationError::Cancelled))
        ));
        assert_eq!(scope.finish().unwrap(), 1);
    }

    #[test]
    fn native_control_checks_the_same_deadline_after_a_real_successful_query() {
        let scratch = Scratch::created("native-control-deadline");
        let cancel = CancellationToken::new();
        let deadline = Instant::now() + Duration::from_secs(1);
        let hook = || std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
        let scope = OpenCountScope::start().unwrap();
        let result = control.query(|| directory_open::ambient(&scratch));
        assert!(matches!(
            result,
            Err(IdentityError::Verification(VerificationError::TimedOut))
        ));
        assert_eq!(scope.finish().unwrap(), 1);
    }

    #[test]
    fn native_control_keeps_first_native_failure_when_its_query_also_cancels() {
        let scratch = Scratch::created("native-control-first-error");
        fs::create_dir(scratch.join("root")).unwrap();
        let root = NativeDirectory::open(&scratch.join("root")).unwrap();
        fs::rename(scratch.join("root"), scratch.join("moved")).unwrap();
        let cancel = CancellationToken::new();
        let seen = Cell::new(0);
        let hook = || {
            seen.set(seen.get() + 1);
            if seen.get()
                == if root.local_directory_opens() == 0 {
                    3
                } else {
                    1
                }
            {
                cancel.cancel();
            }
        };
        let control = VerificationControl::with_query_hook(
            Instant::now() + Duration::from_secs(30),
            &cancel,
            &hook,
        );
        let scope = OpenCountScope::start().unwrap();
        let result = root.recheck_controlled(control);
        assert!(
            matches!(result, Err(IdentityError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
        );
        assert!(cancel.is_cancelled());
        assert_eq!(
            scope.finish().unwrap(),
            u64::from(root.local_directory_opens() != 0)
        );
    }

    #[test]
    fn native_control_checks_after_local_verification_before_any_closing_query() {
        let scratch = Scratch::created("native-control-leaves");
        let root = NativeDirectory::open(&scratch).unwrap();
        let cancel = CancellationToken::new();
        let control =
            VerificationControl::bounded(Instant::now() + Duration::from_secs(30), &cancel);
        let scope = OpenCountScope::start().unwrap();
        let result = crate::filesystem::identity::native::graph::verify_controlled(
            &root,
            control,
            |checked| {
                checked.require(&root)?;
                cancel.cancel();
                Ok::<_, IdentityError>(7)
            },
        );
        assert!(matches!(
            result,
            Err(IdentityError::Verification(VerificationError::Cancelled))
        ));
        assert_eq!(scope.finish().unwrap(), root.local_directory_opens());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn native_control_errors_keep_cancellation_and_deadline_classification_at_consumer_boundaries() {
    use crate::filesystem::identity::entry::EntryError;
    use crate::filesystem::identity::system_directory::SystemDirectoryError;

    for (cause, entry, system) in [
        (
            VerificationError::Cancelled,
            EntryError::Cancelled,
            SystemDirectoryError::Cancelled,
        ),
        (
            VerificationError::TimedOut,
            EntryError::TimedOut,
            SystemDirectoryError::TimedOut,
        ),
    ] {
        assert_eq!(EntryError::from(IdentityError::Verification(cause)), entry);
        assert_eq!(
            SystemDirectoryError::from(IdentityError::Verification(cause)),
            system
        );
    }
}

#[cfg(target_os = "linux")]
mod parents;

#[cfg(target_os = "linux")]
mod ambient;
