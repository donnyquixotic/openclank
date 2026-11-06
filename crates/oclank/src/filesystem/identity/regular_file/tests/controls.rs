use super::*;
use std::cell::Cell;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn supported_fixture() -> Option<(Scratch, File, MountIdentity)> {
    let (fixture, file, expected) = file_fixture();
    if rustix::fs::fstatfs(&file).unwrap().f_type != 0xef53 {
        assert!(matches!(
            regular_file_stamp(&file, expected),
            Err(RegularFileError::Unsupported)
        ));
        assert_ne!(
            std::env::var_os("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").as_deref(),
            Some(std::ffi::OsStr::new("1"))
        );
        return None;
    }
    Some((fixture, file, expected))
}

#[test]
fn regular_profile_controls_check_every_actual_native_metadata_query() {
    let Some((_fixture, file, expected)) = supported_fixture() else {
        return;
    };
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(
        Instant::now() + Duration::from_secs(10),
        &cancel,
        &hook,
    );
    assert_eq!(
        regular_file_stamp_controlled(&file, expected, control)
            .unwrap()
            .byte_len(),
        7
    );
    assert_eq!(queries.get(), 4);
    for cancel_at in 1..=4 {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == cancel_at {
                cancel.cancel();
            }
        };
        let control = VerificationControl::with_query_hook(
            Instant::now() + Duration::from_secs(10),
            &cancel,
            &hook,
        );
        assert!(matches!(
            regular_file_stamp_controlled(&file, expected, control),
            Err(RegularFileError::Cancelled)
        ));
        assert_eq!(queries.get(), cancel_at);
    }
}

#[test]
fn regular_profile_controls_reject_original_deadline_after_actual_mount_query() {
    let Some((_fixture, file, expected)) = supported_fixture() else {
        return;
    };
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 3 {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
    assert!(matches!(
        regular_file_stamp_controlled(&file, expected, control),
        Err(RegularFileError::TimedOut)
    ));
    assert_eq!(queries.get(), 3);
}

#[test]
fn regular_profile_control_errors_preserve_actual_native_failure_before_cancellation() {
    let (fixture, _file, _expected) = file_fixture();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        cancel.cancel();
    };
    let control = VerificationControl::with_query_hook(
        Instant::now() + Duration::from_secs(10),
        &cancel,
        &hook,
    );
    let result = control
        .query(|| {
            rustix::fs::openat(
                rustix::fs::CWD,
                fixture.join("missing"),
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from)
        })
        .map_err(RegularFileError::from);
    assert!(
        matches!(result, Err(RegularFileError::Io(error)) if error.kind() == io::ErrorKind::NotFound)
    );
    assert!(cancel.is_cancelled());
    assert_eq!(queries.get(), 1);
}

#[test]
fn regular_profile_controls_retain_actual_before_and_after_metadata_comparison() {
    let Some((_fixture, file, expected)) = supported_fixture() else {
        return;
    };
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 3 {
            file.set_permissions(fs::Permissions::from_mode(0o400))
                .unwrap();
        }
    };
    let control = VerificationControl::with_query_hook(
        Instant::now() + Duration::from_secs(10),
        &cancel,
        &hook,
    );
    assert!(matches!(
        regular_file_stamp_controlled(&file, expected, control),
        Err(RegularFileError::Changed)
    ));
    assert_eq!(queries.get(), 4);
}
