use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::executable::ExecutableMetadataError;
use crate::filesystem::identity::procfs::{Procfs, descriptor_name::DescriptorNameError};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn program(path: &Path) {
    fs::write(path, b"unread executable fixture").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o111)).unwrap();
}

#[test]
fn kernel_target_frame_counts_fresh_complete_public_and_controlled_rechecks() {
    let scratch = Scratch::created("target-owner-count");
    let path = scratch.join("program");
    program(&path);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let construction = OpenCountScope::start().unwrap();
    let target = KernelTarget::open(&path, &kernel, deadline(), &cancel).unwrap();
    assert_eq!(construction.finish().unwrap(), 12);
    for _ in 0..2 {
        let queried = Cell::new(0);
        let hook = || queried.set(queried.get() + 1);
        let count = OpenCountScope::start().unwrap();
        kernel
            .recheck_target(
                &target,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook),
            )
            .unwrap();
        assert_eq!(queried.get(), 67);
        assert_eq!(count.finish().unwrap(), 6);
        let count = OpenCountScope::start().unwrap();
        target.recheck(deadline(), &cancel).unwrap();
        assert_eq!(count.finish().unwrap(), 6);
    }
}

#[test]
fn kernel_target_frame_checks_every_query_including_effective_access() {
    let scratch = Scratch::created("target-owner-cancel");
    let path = scratch.join("program");
    program(&path);
    let kernel = Procfs::open().unwrap();
    let target = KernelTarget::open(&path, &kernel, deadline(), &CancellationToken::new()).unwrap();
    for stop in 1..=67 {
        let cancel = CancellationToken::new();
        let queried = Cell::new(0);
        let hook = || {
            queried.set(queried.get() + 1);
            if queried.get() == stop {
                cancel.cancel();
            }
        };
        assert_eq!(
            kernel.recheck_target(
                &target,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook)
            ),
            Err(KernelTargetError::Cancelled)
        );
        assert_eq!(queried.get(), stop);
    }
}

#[test]
fn kernel_target_frame_retains_final_metadata_after_invocation_closing() {
    let scratch = Scratch::created("target-owner-final-mode");
    let path = scratch.join("program");
    program(&path);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let target = KernelTarget::open(&path, &kernel, deadline(), &cancel).unwrap();
    let queried = Cell::new(0);
    let hook = || {
        queried.set(queried.get() + 1);
        if queried.get() == 64 {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o711)).unwrap();
        }
    };
    assert_eq!(
        kernel.recheck_target(
            &target,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook)
        ),
        Err(KernelTargetError::Metadata(
            ExecutableMetadataError::Changed
        ))
    );
    assert_eq!(queried.get(), 67);
    assert_eq!(
        target.recheck(deadline(), &cancel),
        Err(KernelTargetError::Metadata(
            ExecutableMetadataError::Changed
        ))
    );
}

#[test]
fn kernel_target_frame_requires_exact_original_invocation_before_endpoint_queries() {
    let scratch = Scratch::created("target-owner-invocation");
    let path = scratch.join("program");
    program(&path);
    let kernel = Procfs::open().unwrap();
    let target = KernelTarget::open(&path, &kernel, deadline(), &CancellationToken::new()).unwrap();
    let other = Procfs::open().unwrap();
    let count = OpenCountScope::start().unwrap();
    assert_eq!(
        other.recheck_target(&target, VerificationControl::unbounded()),
        Err(KernelTargetError::Kernel(DescriptorNameError::Changed))
    );
    assert_eq!(count.finish().unwrap(), 3);
}

#[test]
fn kernel_target_frame_preserves_real_lookup_and_access_failures_before_cancellation() {
    for access_failure in [false, true] {
        let scratch = Scratch::created("target-owner-native-error");
        let path = scratch.join("program");
        program(&path);
        symlink("program", scratch.join("alias")).unwrap();
        let kernel = Procfs::open().unwrap();
        let cancel = CancellationToken::new();
        let target =
            KernelTarget::open(&scratch.join("alias"), &kernel, deadline(), &cancel).unwrap();
        if access_failure {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let queried = Cell::new(0);
        let hook = || {
            queried.set(queried.get() + 1);
            if !access_failure && queried.get() == 31 {
                fs::remove_file(scratch.join("alias")).unwrap();
            }
            if queried.get() == if access_failure { 30 } else { 32 } {
                cancel.cancel();
            }
        };
        let result = kernel.recheck_target(
            &target,
            VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        );
        if access_failure {
            assert_eq!(
                result,
                Err(KernelTargetError::Metadata(ExecutableMetadataError::Io(
                    std::io::ErrorKind::PermissionDenied
                )))
            );
            assert_eq!(queried.get(), 30);
        } else {
            assert_eq!(result, Err(KernelTargetError::Changed));
            assert_eq!(queried.get(), 32);
        }
        assert!(cancel.is_cancelled());
    }
}

#[test]
fn kernel_target_frame_and_constructor_keep_original_deadline_and_cancellation() {
    let scratch = Scratch::created("target-owner-expiry");
    let path = scratch.join("program");
    program(&path);
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let target = KernelTarget::open(&path, &kernel, deadline(), &cancel).unwrap();
    for stop in [1, 67] {
        let deadline = Instant::now() + Duration::from_millis(100);
        let queried = Cell::new(0);
        let hook = || {
            queried.set(queried.get() + 1);
            if queried.get() == stop {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        assert_eq!(
            kernel.recheck_target(
                &target,
                VerificationControl::with_query_hook(deadline, &cancel, &hook)
            ),
            Err(KernelTargetError::TimedOut)
        );
        assert_eq!(queried.get(), stop);
    }
    let constructor_queries = Cell::new(0);
    let hook = || constructor_queries.set(constructor_queries.get() + 1);
    KernelTarget::open_controlled(
        &path,
        &kernel,
        VerificationControl::with_query_hook(deadline(), &cancel, &hook),
        lookup,
    )
    .unwrap();
    assert_eq!(constructor_queries.get(), 126);
    for stop in 1..=126 {
        let cancel = CancellationToken::new();
        let queried = Cell::new(0);
        let hook = || {
            queried.set(queried.get() + 1);
            if queried.get() == stop {
                cancel.cancel();
            }
        };
        assert!(matches!(
            KernelTarget::open_controlled(
                &path,
                &kernel,
                VerificationControl::with_query_hook(deadline(), &cancel, &hook),
                lookup
            ),
            Err(KernelTargetError::Cancelled)
        ));
        assert_eq!(queried.get(), stop);
    }
}
