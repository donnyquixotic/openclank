mod automount;
mod bind_fallback;
mod conformance;

use super::*;
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn selected(scratch: &Scratch) -> std::sync::Arc<NativeDirectory> {
    let selected = NativeDirectory::open(scratch).unwrap();
    assert_eq!(
        selected.route_method == RouteMethod::ExtMetadata,
        raw_statx_backend() && rustix::fs::fstatfs(&selected.directory.0).unwrap().f_type == 0xef53
    );
    selected
}

#[test]
fn metadata_routes_preserve_original_aliases_children_and_physical_parents() {
    automount::check_if_requested();
    conformance::relative_and_exchange();
    conformance::query_scaling();
    let scratch = Scratch::created("metadata-route-selections");
    fs::create_dir_all(scratch.join("root/child")).unwrap();
    symlink("root", scratch.join("alias")).unwrap();
    let ambient = NativeDirectory::open(&scratch.join("alias")).unwrap();
    let child = ambient.open_child(std::ffi::OsStr::new("child")).unwrap();
    let physical = NativeDirectory::open(&scratch.join("root/child"))
        .unwrap()
        .parent()
        .unwrap()
        .unwrap();
    for directory in [&ambient, &child, &physical] {
        directory.recheck().unwrap();
        directory
            .check_reopened(VerificationControl::unbounded())
            .unwrap();
    }
    fs::rename(scratch.join("root/child"), scratch.join("root/retired")).unwrap();
    symlink("retired", scratch.join("root/child")).unwrap();
    assert!(child.recheck().is_err());
    fs::remove_file(scratch.join("alias")).unwrap();
    symlink("root/retired", scratch.join("alias")).unwrap();
    assert!(ambient.recheck().is_err());
}

#[test]
fn metadata_routes_latch_opening_and_final_name_changes_despite_immediate_restoration() {
    for observed_query in [2, 6] {
        let scratch = Scratch::created("metadata-route-restored-name");
        fs::create_dir(scratch.join("root")).unwrap();
        let original = scratch.join("root");
        let moved = scratch.join("moved");
        let directory = NativeDirectory::open(&original).unwrap();
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == observed_query - 1 {
                fs::rename(&original, &moved).unwrap();
                symlink(&moved, &original).unwrap();
            }
            if queries.get() == observed_query {
                fs::remove_file(&original).unwrap();
                fs::rename(&moved, &original).unwrap();
            }
        };
        let controls = VerificationControl::with_query_hook(
            Instant::now() + Duration::from_secs(10),
            &cancel,
            &hook,
        );
        assert!(matches!(
            check(&directory, controls),
            Err(IdentityError::Changed)
        ));
        assert_eq!(queries.get(), if observed_query == 2 { 4 } else { 6 });
        directory.recheck().unwrap();
    }
}

#[test]
fn metadata_routes_keep_literal_deleted_suffix_and_unrelated_directory_changes() {
    let scratch = Scratch::created("metadata-route-literal-deleted");
    fs::create_dir(scratch.join("cache (deleted)")).unwrap();
    let directory = NativeDirectory::open(&scratch.join("cache (deleted)")).unwrap();
    fs::write(directory.canonical.join("unrelated"), b"ordinary child").unwrap();
    assert!(check(&directory, VerificationControl::unbounded()).unwrap());
    directory.recheck().unwrap();
}

#[test]
fn metadata_routes_require_fields_and_mount_but_do_not_erase_object_or_native_failures() {
    bind_fallback::check_if_requested();
    let non_ext = NativeDirectory::open(Path::new("/proc")).unwrap();
    assert!(non_ext.route_method == RouteMethod::Reopen);
    non_ext
        .check_local(VerificationControl::unbounded())
        .unwrap();
    non_ext
        .check_reopened(VerificationControl::unbounded())
        .unwrap();
    let scratch = Scratch::created("metadata-route-fallback");
    let directory = selected(&scratch);
    for field in [StatxFlags::TYPE, StatxFlags::INO, StatxFlags::MNT_ID] {
        for missing_query in 1..=4 {
            let count = Cell::new(0);
            let result = check_with(&directory, VerificationControl::unbounded(), |query| {
                let mut stat = query.run(&directory)?;
                count.set(count.get() + 1);
                if count.get() == missing_query {
                    stat.stx_mask &= !field.bits();
                }
                Ok(stat)
            });
            assert!(!result.unwrap());
            assert_eq!(count.get(), missing_query);
        }
    }
    let result = check_with(&directory, VerificationControl::unbounded(), |query| {
        let mut stat = query.run(&directory)?;
        if matches!(query, Query::Selected) {
            stat.stx_mnt_id += 1;
        }
        Ok(stat)
    });
    assert!(!result.unwrap());
    let result = check_with(&directory, VerificationControl::unbounded(), |query| {
        let mut stat = query.run(&directory)?;
        if matches!(query, Query::Canonical) {
            stat.stx_ino += 1;
        }
        Ok(stat)
    });
    assert!(matches!(result, Err(IdentityError::Changed)));
    for errno in [libc::ENOSYS, libc::EACCES, libc::EIO] {
        let cancel = CancellationToken::new();
        let controls =
            VerificationControl::bounded(Instant::now() + Duration::from_secs(10), &cancel);
        let result = check_with(&directory, controls, |_| {
            cancel.cancel();
            Err(io::Error::from_raw_os_error(errno))
        });
        assert!(
            matches!(result, Err(IdentityError::Io(error)) if error.raw_os_error()==Some(errno))
        );
    }
}

#[test]
fn metadata_routes_stop_after_every_query_without_directory_opens_or_cached_success() {
    use crate::filesystem::identity::directory_open::counter::OpenCountScope;
    let scratch = Scratch::created("metadata-route-controls");
    let directory = selected(&scratch);
    for stop in 1..=6 {
        let count = Cell::new(0);
        let cancel = CancellationToken::new();
        let hook = || {
            count.set(count.get() + 1);
            if count.get() == stop {
                cancel.cancel();
            }
        };
        let controls = VerificationControl::with_query_hook(
            Instant::now() + Duration::from_secs(10),
            &cancel,
            &hook,
        );
        let opens = OpenCountScope::start().unwrap();
        assert!(matches!(
            check(&directory, controls),
            Err(IdentityError::Verification(_))
        ));
        assert_eq!(count.get(), stop);
        assert_eq!(opens.finish().unwrap(), 0);
    }
    for _ in 0..2 {
        assert!(check(&directory, VerificationControl::unbounded()).unwrap());
    }
}

#[test]
fn metadata_capture_backend_gate_precedes_probes_and_capability_absence_keeps_controls() {
    let cancel = CancellationToken::new();
    let controls = VerificationControl::bounded(Instant::now() + Duration::from_secs(10), &cancel);
    let probe_called = Cell::new(false);
    let stopped = CancellationToken::new();
    stopped.cancel();
    assert!(matches!(
        capture_with(
            VerificationControl::bounded(Instant::now() + Duration::from_secs(10), &stopped),
            true,
            || {
                probe_called.set(true);
                Ok(0xef53)
            },
            || Err(rustix::io::Errno::IO),
        ),
        Err(IdentityError::Verification(_))
    ));
    assert!(!probe_called.get());
    let method = capture_with(
        controls,
        false,
        || {
            probe_called.set(true);
            Err(io::ErrorKind::PermissionDenied.into())
        },
        || {
            probe_called.set(true);
            Err(rustix::io::Errno::IO)
        },
    )
    .unwrap();
    assert!(method == RouteMethod::Reopen);
    assert!(!probe_called.get());
    for backend in [true, false] {
        let method = capture_with(
            controls,
            backend,
            || Ok(0),
            || {
                probe_called.set(true);
                Err(rustix::io::Errno::IO)
            },
        )
        .unwrap();
        assert!(method == RouteMethod::Reopen);
        assert!(!probe_called.get());
    }
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 2 {
            cancel.cancel();
        }
    };
    let controls = VerificationControl::with_query_hook(
        Instant::now() + Duration::from_secs(10),
        &cancel,
        &hook,
    );
    assert!(matches!(
        capture_with(
            controls,
            true,
            || Ok(0xef53),
            || Err(rustix::io::Errno::NOSYS)
        ),
        Err(IdentityError::Verification(_))
    ));
    assert_eq!(queries.get(), 2);
    for errno in [
        rustix::io::Errno::ACCESS,
        rustix::io::Errno::PERM,
        rustix::io::Errno::INVAL,
        rustix::io::Errno::IO,
    ] {
        let cancel = CancellationToken::new();
        let controls =
            VerificationControl::bounded(Instant::now() + Duration::from_secs(10), &cancel);
        let result = capture_with(
            controls,
            true,
            || Ok(0xef53),
            || {
                cancel.cancel();
                Err(errno)
            },
        );
        assert!(
            matches!(result, Err(IdentityError::Io(error)) if error.raw_os_error()==Some(errno.raw_os_error()))
        );
    }
}

#[test]
fn metadata_routes_native_syscall_error_remains_first_after_capture() {
    use std::io::Write as _;
    let scratch = Scratch::created("metadata-route-native-syscall");
    writeln!(io::stderr().lock(), "ROUTE_METADATA_CAPTURE_BEGIN").unwrap();
    let directory = if std::env::var_os("OPENCLANK_TEST_ROUTE_CAPTURE_ENOSYS").is_some() {
        let directory = NativeDirectory::open(&scratch).unwrap();
        assert!(directory.route_method == RouteMethod::Reopen);
        writeln!(
            io::stderr().lock(),
            "ROUTE_METADATA_CAPTURE_FALLBACK_PROVED"
        )
        .unwrap();
        directory
    } else {
        selected(&scratch)
    };
    writeln!(io::stderr().lock(), "ROUTE_METADATA_RECHECK_BEGIN").unwrap();
    if let Ok(errno) = std::env::var("OPENCLANK_TEST_ROUTE_STATX_ERRNO") {
        let errno: i32 = errno.parse().unwrap();
        let cancel = CancellationToken::new();
        let hook = || cancel.cancel();
        let controls = VerificationControl::with_query_hook(
            Instant::now() + Duration::from_secs(10),
            &cancel,
            &hook,
        );
        let result = directory.check_local(controls);
        assert!(
            matches!(result, Err(IdentityError::Io(error)) if error.raw_os_error()==Some(errno))
        );
        assert!(cancel.is_cancelled());
    } else {
        directory
            .check_local(VerificationControl::unbounded())
            .unwrap();
    }
}

#[test]
fn metadata_routes_query_canonical_route_independently_and_latch_restored_substitution() {
    let scratch = Scratch::created("metadata-route-canonical-substitution");
    fs::create_dir(scratch.join("root")).unwrap();
    fs::create_dir(scratch.join("other")).unwrap();
    symlink("root", scratch.join("alias")).unwrap();
    let directory = NativeDirectory::open(&scratch.join("alias")).unwrap();
    let count = Cell::new(0);
    let cancel = CancellationToken::new();
    let hook = || {
        count.set(count.get() + 1);
        if count.get() == 3 {
            fs::rename(scratch.join("root"), scratch.join("retired")).unwrap();
            symlink("other", scratch.join("root")).unwrap();
        }
        if count.get() == 4 {
            fs::remove_file(scratch.join("root")).unwrap();
            fs::rename(scratch.join("retired"), scratch.join("root")).unwrap();
        }
    };
    let controls = VerificationControl::with_query_hook(
        Instant::now() + Duration::from_secs(10),
        &cancel,
        &hook,
    );
    assert!(matches!(
        check(&directory, controls),
        Err(IdentityError::Changed)
    ));
    assert_eq!(count.get(), 4);
    directory.recheck().unwrap();
}

#[test]
fn metadata_routes_distinguish_complete_object_changes_from_inconclusive_mount_routes() {
    let scratch = Scratch::created("metadata-route-complete-identities");
    let directory = selected(&scratch);
    for fault_query in 1..=4 {
        for field in ["kind", "device-major", "device-minor", "inode", "mount"] {
            let queries = Cell::new(0);
            let result = check_with(&directory, VerificationControl::unbounded(), |query| {
                let mut stat = query.run(&directory)?;
                queries.set(queries.get() + 1);
                if queries.get() == fault_query {
                    match field {
                        "kind" => stat.stx_mode = u16::try_from(libc::S_IFREG).unwrap(),
                        "device-major" => stat.stx_dev_major ^= 1,
                        "device-minor" => stat.stx_dev_minor ^= 1,
                        "inode" => stat.stx_ino ^= 1,
                        "mount" => stat.stx_mnt_id ^= 1,
                        _ => unreachable!(),
                    }
                }
                Ok(stat)
            });
            if field == "mount" && fault_query != 4 {
                assert!(matches!(result, Ok(false)), "query {fault_query}, {field}");
            } else {
                assert!(
                    matches!(result, Err(IdentityError::Changed)),
                    "query {fault_query}, {field}"
                );
            }
        }
    }
}
