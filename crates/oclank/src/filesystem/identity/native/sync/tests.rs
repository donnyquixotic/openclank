use super::super::{directory_open, sync_directory_file_controlled};
use super::*;
use crate::filesystem::identity::VerificationError;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::fixture::Scratch;
use cap_fs_ext::MetadataExt as _;
use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn census(selected: &NativeDirectory) -> Result<usize, IdentityError> {
    let queries = Cell::new(0);
    selected.sync_controlled(VerificationControl::with_query_hook(
        deadline(),
        &CancellationToken::new(),
        &|| {
            queries.set(queries.get() + 1);
        },
    ))?;
    Ok(queries.get())
}

fn descriptors(selected: &NativeDirectory) -> std::io::Result<u64> {
    let expected = selected.directory().0.dir_metadata()?;
    fs::read_dir("/proc/self/fd")?.try_fold(0, |count, entry| {
        let entry = entry?;
        let metadata = match fs::metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(count),
            Err(error) => return Err(error),
        };
        Ok(count + u64::from(metadata.dev() == expected.dev() && metadata.ino() == expected.ino()))
    })
}

#[test]
fn directory_sync_keeps_two_fresh_complete_identity_cuts_and_one_readable_open() {
    for depth in [0, 3, 9] {
        let fixture = Scratch::created("controlled-directory-sync-count");
        let mut selected = NativeDirectory::open(&fixture).unwrap();
        for _ in 0..depth {
            fs::create_dir(selected.canonical_path().join("child")).unwrap();
            selected = selected.open_child(OsStr::new("child")).unwrap();
        }
        let mut members = HashSet::new();
        let mut next = Some(selected.as_ref());
        while let Some(directory) = next {
            members.insert(std::ptr::from_ref(directory));
            next = directory.original_anchor();
        }
        assert_eq!(members.len(), depth + 1);
        for _ in 0..2 {
            let counter = OpenCountScope::start().unwrap();
            assert_eq!(
                census(&selected).unwrap(),
                4 * native_queries() * members.len() + 4
            );
            assert_eq!(
                counter.finish_counts().unwrap().directories,
                4 * u64::try_from(native_opens() * members.len()).unwrap() + 1
            );
        }
        let counter = OpenCountScope::start().unwrap();
        selected.sync_all().unwrap();
        assert_eq!(
            counter.finish_counts().unwrap().directories,
            4 * u64::try_from(native_opens() * members.len()).unwrap() + 1
        );
    }
}

#[test]
fn directory_sync_checks_each_native_query_and_closes_temporary_handles_on_cancel() {
    let fixture = Scratch::created("controlled-directory-sync-cancel");
    let selected = NativeDirectory::open(&fixture).unwrap();
    let baseline = descriptors(&selected).unwrap();
    assert_eq!(census(&selected).unwrap(), 4 * native_queries() + 4);
    for stop in 1..=census(&selected).unwrap() {
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let result = selected.sync_controlled(VerificationControl::with_query_hook(
            deadline(),
            &cancel,
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            },
        ));
        assert!(
            matches!(
                result,
                Err(IdentityError::Verification(VerificationError::Cancelled))
            ),
            "query {stop}"
        );
        assert_eq!(queries.get(), stop);
        assert_eq!(descriptors(&selected).unwrap(), baseline, "query {stop}");
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let counter = OpenCountScope::start().unwrap();
    assert!(
        selected
            .sync_controlled(VerificationControl::bounded(deadline(), &cancel))
            .is_err()
    );
    assert!(
        selected
            .sync_controlled(VerificationControl::bounded(
                Instant::now(),
                &CancellationToken::new()
            ))
            .is_err()
    );
    assert_eq!(counter.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn directory_sync_requires_a_readable_same_object_directory_before_the_effect() {
    let fixture = Scratch::created("controlled-directory-sync-object");
    fs::create_dir(fixture.join("other")).unwrap();
    let selected = NativeDirectory::open(&fixture).unwrap();
    let readable = directory_open::readable(selected.directory()).unwrap();
    let flags = rustix::fs::fcntl_getfl(&readable).unwrap();
    assert_eq!(
        flags & rustix::fs::OFlags::ACCMODE,
        rustix::fs::OFlags::RDONLY
    );
    assert!(!flags.contains(rustix::fs::OFlags::PATH));
    sync_directory_file_controlled(
        selected.directory(),
        &readable,
        VerificationControl::unbounded(),
    )
    .unwrap();
    let other = NativeDirectory::open(&fixture.join("other")).unwrap();
    let wrong = directory_open::readable(other.directory()).unwrap();
    let queries = Cell::new(0);
    let result = sync_directory_file_controlled(
        selected.directory(),
        &wrong,
        VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
            queries.set(queries.get() + 1);
        }),
    );
    assert!(matches!(result, Err(IdentityError::Changed)));
    assert_eq!(queries.get(), 2);
}

#[test]
fn directory_sync_preserves_actual_native_sync_failure_before_late_cancel() {
    let fixture = Scratch::created("controlled-directory-sync-native-error");
    let selected = NativeDirectory::open(&fixture).unwrap();
    let fd = rustix::fs::openat(
        &selected.directory().0,
        c".",
        rustix::fs::OFlags::PATH | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .unwrap();
    let path_only = cap_std::fs::File::from_std(fs::File::from(fd));
    let queries = Cell::new(0);
    let cancel = CancellationToken::new();
    let result = sync_directory_file_controlled(
        selected.directory(),
        &path_only,
        VerificationControl::with_query_hook(deadline(), &cancel, &|| {
            queries.set(queries.get() + 1);
            if queries.get() == 3 {
                cancel.cancel();
            }
        }),
    );
    assert!(
        matches!(result, Err(IdentityError::Io(error)) if error.raw_os_error() == Some(rustix::io::Errno::BADF.raw_os_error()))
    );
    assert_eq!(queries.get(), 3);
    assert!(cancel.is_cancelled());
}

#[test]
fn directory_sync_closes_original_aliases_and_keeps_original_deadlines() {
    for stop in [2 * native_queries() + 1, 2 * native_queries() + 4] {
        let fixture = Scratch::created("controlled-directory-sync-alias");
        fs::create_dir(fixture.join("original")).unwrap();
        fs::create_dir(fixture.join("other")).unwrap();
        symlink("original", fixture.join("alias")).unwrap();
        let selected = NativeDirectory::open(&fixture.join("alias")).unwrap();
        let queries = Cell::new(0);
        let result = selected.sync_controlled(VerificationControl::with_query_hook(
            deadline(),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    fs::remove_file(fixture.join("alias")).unwrap();
                    symlink("other", fixture.join("alias")).unwrap();
                }
            },
        ));
        assert!(matches!(result, Err(IdentityError::Changed)));
    }
    let fixture = Scratch::created("controlled-directory-sync-deadline");
    let selected = NativeDirectory::open(&fixture).unwrap();
    for stop in [
        2 * native_queries() + 1,
        2 * native_queries() + 4,
        4 * native_queries() + 4,
    ] {
        let end = Instant::now() + Duration::from_secs(1);
        let queries = Cell::new(0);
        let result = selected.sync_controlled(VerificationControl::with_query_hook(
            end,
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    std::thread::sleep(end.saturating_duration_since(Instant::now()));
                }
            },
        ));
        assert!(matches!(
            result,
            Err(IdentityError::Verification(VerificationError::TimedOut))
        ));
        assert_eq!(queries.get(), stop);
    }
}
