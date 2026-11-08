use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use std::cell::Cell;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[test]
fn directory_name_profile_controls_check_each_real_query_on_opening_profile_and_closing() {
    let scratch = Scratch::created("profile-controls-all-queries");
    let root = NativeDirectory::open(&scratch).unwrap();
    if rustix::fs::fstatfs(&root.directory().0).unwrap().f_type != EXT_FAMILY {
        assert!(matches!(
            directory_mount(&root),
            Err(NameProfileError::Unsupported)
        ));
        assert_ne!(
            std::env::var("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").as_deref(),
            Ok("1")
        );
        return;
    }
    for cancel_at in 1_u64..=2 * root.local_query_count() + 8 {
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
        let result = directory_mount_controlled(&root, control);
        assert!(matches!(
            result,
            Err(NameProfileError::Identity(IdentityError::Verification(
                VerificationError::Cancelled
            )))
        ));
        assert_eq!(queries.get(), cancel_at);
        let q = root.local_query_count();
        let opens = [1, 5, q + 4, q + 9, q + 13]
            .iter()
            .filter(|point| {
                **point <= cancel_at && (**point == q + 4 || root.local_directory_opens() != 0)
            })
            .count();
        assert_eq!(scope.finish().unwrap(), u64::try_from(opens).unwrap());
    }
}

#[test]
fn directory_name_profile_controls_preempt_before_querying_and_keep_uncontrolled_api_behavior() {
    let scratch = Scratch::created("profile-controls-preempt");
    let root = NativeDirectory::open(&scratch).unwrap();
    for cancelled in [false, true] {
        let cancel = CancellationToken::new();
        let deadline = if cancelled {
            cancel.cancel();
            Instant::now() + Duration::from_secs(30)
        } else {
            Instant::now()
        };
        let scope = OpenCountScope::start().unwrap();
        let result =
            directory_mount_controlled(&root, VerificationControl::bounded(deadline, &cancel));
        let cause = if cancelled {
            VerificationError::Cancelled
        } else {
            VerificationError::TimedOut
        };
        assert!(
            matches!(result, Err(NameProfileError::Identity(IdentityError::Verification(actual))) if actual == cause)
        );
        assert_eq!(scope.finish().unwrap(), 0);
    }
    let actual = rustix::fs::fstatfs(&root.directory().0).unwrap();
    if actual.f_type == EXT_FAMILY {
        directory_mount(&root).unwrap();
    } else {
        assert!(matches!(
            directory_mount(&root),
            Err(NameProfileError::Unsupported)
        ));
    }
}

#[test]
fn directory_name_profile_controls_preserve_owner_io_failures_when_native_queries_cancel() {
    let scratch = Scratch::created("profile-controls-first-error");
    let root = NativeDirectory::open(&scratch).unwrap();
    if rustix::fs::fstatfs(&root.directory().0).unwrap().f_type != EXT_FAMILY {
        assert!(matches!(
            directory_mount(&root),
            Err(NameProfileError::Unsupported)
        ));
        assert_ne!(
            std::env::var("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").as_deref(),
            Ok("1")
        );
        return;
    }
    let cancel = CancellationToken::new();
    let control = VerificationControl::bounded(Instant::now() + Duration::from_secs(30), &cancel);
    let mounts = Cell::new(0);
    let scope = OpenCountScope::start().unwrap();
    let result = graph::verify_controlled(&root, control, |checked| {
        directory_mount_query(
            &checked,
            &root,
            directory_open::readable,
            |readable| {
                flags(readable)?;
                cancel.cancel();
                Err(io::Error::from(io::ErrorKind::PermissionDenied).into())
            },
            |fd| {
                mounts.set(mounts.get() + 1);
                mount(&fd)
            },
        )
    });
    assert!(
        matches!(result, Err(NameProfileError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied)
    );
    assert!(cancel.is_cancelled());
    assert_eq!(mounts.get(), 2);
    assert_eq!(scope.finish().unwrap(), root.local_directory_opens() + 1);

    let cancel = CancellationToken::new();
    let control = VerificationControl::bounded(Instant::now() + Duration::from_secs(30), &cancel);
    let scope = OpenCountScope::start().unwrap();
    let result = graph::verify_controlled(&root, control, |checked| {
        directory_mount_query(
            &checked,
            &root,
            |_| {
                let result = directory_open::ambient(&scratch.join("missing"))
                    .and_then(|selected| directory_open::readable(&selected));
                cancel.cancel();
                result
            },
            flags,
            |fd| mount(&fd),
        )
    });
    assert!(
        matches!(result, Err(NameProfileError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
    assert!(cancel.is_cancelled());
    assert_eq!(scope.finish().unwrap(), root.local_directory_opens() + 1);
}

#[test]
fn directory_name_profile_controls_check_original_deadline_after_actual_flags_query() {
    let scratch = Scratch::created("profile-controls-deadline");
    let root = NativeDirectory::open(&scratch).unwrap();
    if rustix::fs::fstatfs(&root.directory().0).unwrap().f_type != EXT_FAMILY {
        assert!(matches!(
            directory_mount(&root),
            Err(NameProfileError::Unsupported)
        ));
        assert_ne!(
            std::env::var("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").as_deref(),
            Ok("1")
        );
        return;
    }
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == root.local_query_count() + 7 {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    let result = directory_mount_controlled(&root, control);
    assert!(matches!(
        result,
        Err(NameProfileError::Identity(IdentityError::Verification(
            VerificationError::TimedOut
        )))
    ));
    assert_eq!(queries.get(), root.local_query_count() + 7);
    assert_eq!(scope.finish().unwrap(), root.local_directory_opens() + 1);
}
