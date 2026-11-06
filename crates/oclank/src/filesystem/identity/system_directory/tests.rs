use super::*;
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::name_profile::directory_mount;
use crate::fixture::Scratch;
use std::error::Error;
use std::path::Path;
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn root() -> Arc<NativeDirectory> {
    NativeDirectory::open(Path::new("/")).unwrap()
}

#[test]
fn system_directory_observes_native_root_owned_shared_protected_directory() {
    let directory = root();
    let stat = rustix::fs::fstat(&directory.directory().0).unwrap();
    assert_eq!(stat.st_uid, 0);
    assert_eq!(stat.st_mode & 0o022, 0);
    assert_ne!(stat.st_mode & 0o055, 0);
    let cancel = CancellationToken::new();
    let selected = SystemDirectoryMetadata::observe(directory, deadline(), &cancel).unwrap();
    assert!(same_metadata(&stat, &selected.metadata));
    assert_eq!(
        selected.mount,
        directory_mount(&selected.directory).unwrap()
    );
    selected.recheck(deadline(), &cancel).unwrap();
}

#[test]
fn system_directory_refuses_wrong_native_owner_kind_and_non_owner_write_bits() {
    let directory = root();
    let actual = rustix::fs::fstat(&directory.directory().0).unwrap();
    let mut wrong = actual;
    wrong.st_uid = 1;
    assert_eq!(
        require_metadata(&wrong),
        Err(SystemDirectoryError::WrongOwner)
    );
    for bit in [0o020, 0o002] {
        let mut wrong = actual;
        wrong.st_mode |= bit;
        assert_eq!(
            require_metadata(&wrong),
            Err(SystemDirectoryError::InsecureAccess)
        );
    }
    let mut wrong = actual;
    wrong.st_mode = FileType::RegularFile.as_raw_mode();
    assert_eq!(
        require_metadata(&wrong),
        Err(SystemDirectoryError::WrongKind)
    );
    let scratch = Scratch::created("system-dir-owner");
    let directory = NativeDirectory::open(&scratch).unwrap();
    if rustix::fs::fstat(&directory.directory().0).unwrap().st_uid != 0 {
        assert!(matches!(
            SystemDirectoryMetadata::observe(directory, deadline(), &CancellationToken::new()),
            Err(SystemDirectoryError::WrongOwner)
        ));
    }
}

#[test]
fn system_directory_rechecks_full_precision_original_stamps_and_mount_identity() {
    let cancel = CancellationToken::new();
    for change in [0, 1, 2, 3, 4, 5] {
        let mut selected = SystemDirectoryMetadata::observe(root(), deadline(), &cancel).unwrap();
        match change {
            0 => selected.metadata.st_mtime_nsec ^= 1,
            1 => selected.metadata.st_ctime_nsec ^= 1,
            2 => selected.metadata.st_nlink ^= 1,
            3 => selected.mount.id ^= 1,
            4 => selected.mount.major ^= 1,
            5 => selected.mount.minor ^= 1,
            _ => unreachable!(),
        }
        assert_eq!(
            selected.recheck(deadline(), &cancel),
            Err(SystemDirectoryError::Changed)
        );
    }
}

#[test]
fn system_directory_brackets_actual_name_query_with_full_metadata() {
    let directory = root();
    let cancel = CancellationToken::new();
    let mut reads = 0;
    assert!(matches!(
        observe_facts_with_metadata(
            &directory,
            deadline(),
            &cancel,
            directory_mount_controlled,
            || {
                let mut actual =
                    rustix::fs::fstat(&directory.directory().0).map_err(io::Error::from)?;
                reads += 1;
                if reads == 2 {
                    actual.st_ctime_nsec ^= 1;
                }
                Ok(actual)
            }
        ),
        Err(SystemDirectoryError::Changed)
    ));
    assert_eq!(reads, 2);
}

#[test]
fn system_directory_rejects_actual_unsupported_filesystem_and_sanitizes_query_failures() {
    let cancel = CancellationToken::new();
    assert!(matches!(
        SystemDirectoryMetadata::observe(
            NativeDirectory::open(Path::new("/proc")).unwrap(),
            deadline(),
            &cancel
        ),
        Err(SystemDirectoryError::Unsupported)
    ));
    let directory = root();
    for identity in [false, true] {
        let error = observe_facts(&directory, deadline(), &cancel, |directory, control| {
            directory_mount_controlled(directory, control)?;
            let error = io::Error::new(io::ErrorKind::PermissionDenied, "secret-canary-path");
            if identity {
                Err(NameProfileError::Identity(IdentityError::Io(error)))
            } else {
                Err(NameProfileError::Io(error))
            }
        })
        .unwrap_err();
        if identity {
            assert_eq!(
                error,
                SystemDirectoryError::Entry(EntryError::Io(io::ErrorKind::PermissionDenied))
            );
        } else {
            assert_eq!(
                error,
                SystemDirectoryError::Io(io::ErrorKind::PermissionDenied)
            );
        }
        let mut cause: Option<&dyn Error> = Some(&error);
        while let Some(error) = cause {
            assert!(!error.to_string().contains("secret-canary"));
            assert!(!format!("{error:?}").contains("secret-canary"));
            cause = error.source();
        }
    }
}

#[test]
fn system_directory_stops_before_native_queries_and_before_return() {
    let cancel = CancellationToken::new();
    assert!(matches!(
        SystemDirectoryMetadata::observe(root(), Instant::now(), &cancel),
        Err(SystemDirectoryError::TimedOut)
    ));
    assert!(matches!(
        SystemDirectoryMetadata::observe_with(root(), deadline(), &cancel, || cancel.cancel()),
        Err(SystemDirectoryError::Cancelled)
    ));
    assert!(matches!(
        SystemDirectoryMetadata::observe(root(), deadline(), &cancel),
        Err(SystemDirectoryError::Cancelled)
    ));
}

#[test]
fn system_directory_propagates_actual_controls_through_identity_profile_and_metadata_queries() {
    use std::cell::Cell;

    let directory = root();
    for cancel_at in 1_u64..=58 {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let reads = Cell::new(0);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == cancel_at {
                cancel.cancel();
            }
        };
        let deadline = deadline();
        let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
        let scope =
            crate::filesystem::identity::directory_open::counter::OpenCountScope::start().unwrap();
        let result =
            observe_facts_controlled(&directory, control, directory_mount_controlled, || {
                reads.set(reads.get() + 1);
                Ok(rustix::fs::fstat(&directory.directory().0).map_err(io::Error::from)?)
            });
        assert!(matches!(result, Err(SystemDirectoryError::Cancelled)));
        assert_eq!(queries.get(), cancel_at);
        assert_eq!(
            reads.get(),
            if cancel_at <= 16 {
                0
            } else if cancel_at <= 41 {
                1
            } else {
                2
            }
        );
        let opens = [1, 5, 9, 13, 18, 22, 29, 34, 38, 43, 47, 51, 55]
            .iter()
            .filter(|point| **point <= cancel_at)
            .count();
        assert_eq!(scope.finish().unwrap(), u64::try_from(opens).unwrap());
    }
}

#[test]
fn system_directory_default_controls_preempt_identity_profile_and_metadata_queries() {
    use crate::filesystem::identity::directory_open::counter::OpenCountScope;
    use std::cell::Cell;

    let directory = root();
    for cancelled in [false, true] {
        let cancel = CancellationToken::new();
        let deadline = if cancelled {
            cancel.cancel();
            deadline()
        } else {
            Instant::now()
        };
        let reads = Cell::new(0);
        let mounts = Cell::new(0);
        let scope = OpenCountScope::start().unwrap();
        let result = observe_facts_with_metadata(
            &directory,
            deadline,
            &cancel,
            |directory, control| {
                mounts.set(mounts.get() + 1);
                directory_mount_controlled(directory, control)
            },
            || {
                reads.set(reads.get() + 1);
                Ok(rustix::fs::fstat(&directory.directory().0).map_err(io::Error::from)?)
            },
        );
        assert_eq!(
            result.unwrap_err(),
            if cancelled {
                SystemDirectoryError::Cancelled
            } else {
                SystemDirectoryError::TimedOut
            }
        );
        assert_eq!(scope.finish().unwrap(), 0);
        assert_eq!(reads.get(), 0);
        assert_eq!(mounts.get(), 0);
    }
}
