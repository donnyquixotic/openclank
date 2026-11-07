use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::{IdentityError, VerificationError};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::fs;
use std::io::Seek as _;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn flags(file: &File) -> io::Result<u32> {
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd()))?;
    let raw = info
        .lines()
        .find_map(|line| line.strip_prefix("flags:\t"))
        .ok_or_else(|| io::Error::other("missing descriptor flags"))?;
    u32::from_str_radix(raw, 8).map_err(|_| io::Error::other("invalid descriptor flags"))
}

fn descriptors() -> io::Result<u64> {
    fs::read_dir("/proc/self/fd")?.try_fold(0, |count, entry| entry.map(|_| count + 1))
}

#[test]
fn native_private_open_counts_actual_repeated_syscalls_and_retains_readonly_flags_without_body_io()
{
    let scratch = Scratch::created("private-native-open-count");
    fs::write(scratch.join("file"), b"original").unwrap();
    let directory = Directory::open(&scratch).unwrap();
    for _ in 0..2 {
        let count = OpenCountScope::start().unwrap();
        let queries = Cell::new(0);
        let mut file = open_regular_controlled(
            &directory,
            OsStr::new("file"),
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                queries.set(queries.get() + 1);
            }),
        )
        .unwrap();
        let counts = count.finish_counts().unwrap();
        assert_eq!(queries.get(), 3);
        assert_eq!(counts.directories, 0);
        assert_eq!(counts.entries, 1);
        assert_eq!(counts.directory_upper_bound(), 1);
        let required =
            u32::try_from(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC).unwrap();
        let actual = flags(&file).unwrap();
        assert_eq!(actual & required, required);
        assert_eq!(
            actual & u32::try_from(libc::O_ACCMODE | libc::O_TRUNC).unwrap(),
            0
        );
        assert_eq!(file.stream_position().unwrap(), 0);
        assert!(file.metadata().unwrap().is_file());
    }
    let count = OpenCountScope::start().unwrap();
    let _file = super::super::open_regular(&directory, OsStr::new("file")).unwrap();
    let counts = count.finish_counts().unwrap();
    assert_eq!(counts.directories, 0);
    assert_eq!(counts.entries, 1);
    assert_eq!(fs::read(scratch.join("file")).unwrap(), b"original");
}

#[test]
fn native_private_open_refuses_invalid_names_conversion_failures_missing_and_original_wrong_kinds()
{
    let scratch = Scratch::created("private-native-open-input");
    fs::write(scratch.join("file"), b"original").unwrap();
    fs::create_dir(scratch.join("directory")).unwrap();
    symlink("file", scratch.join("link")).unwrap();
    symlink("missing", scratch.join("broken")).unwrap();
    let directory = Directory::open(&scratch).unwrap();
    for name in ["", ".", "..", "../file", "one/two", "/file"] {
        let queries = Cell::new(0);
        let count = OpenCountScope::start().unwrap();
        assert!(matches!(
            open_regular_controlled(
                &directory,
                OsStr::new(name),
                VerificationControl::with_query_hook(
                    deadline(),
                    &CancellationToken::new(),
                    &|| {
                        queries.set(queries.get() + 1);
                    }
                )
            ),
            Err(PrivateFileError::Identity(IdentityError::InvalidName))
        ));
        assert_eq!(queries.get(), 0);
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    }
    for name in ["directory", "link", "broken"] {
        let count = OpenCountScope::start().unwrap();
        assert!(matches!(
            open_regular_controlled(
                &directory,
                OsStr::new(name),
                VerificationControl::unbounded()
            ),
            Err(PrivateFileError::WrongKindOrSymlink)
        ));
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    }
    for (name, kind) in [
        ("missing", io::ErrorKind::NotFound),
        ("bad\0name", io::ErrorKind::InvalidInput),
    ] {
        let count = OpenCountScope::start().unwrap();
        assert!(
            matches!(open_regular_controlled(&directory,OsStr::new(name),VerificationControl::unbounded()),Err(PrivateFileError::Io(error)) if error.kind()==kind)
        );
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
    }
}

#[test]
fn native_private_open_controls_each_query_and_preserves_original_deadlines_and_zero_io() {
    let scratch = Scratch::created("private-native-open-control");
    fs::write(scratch.join("file"), b"original").unwrap();
    let directory = Directory::open(&scratch).unwrap();
    for stop in 1..=3 {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let count = OpenCountScope::start().unwrap();
        let before = descriptors().unwrap();
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                cancel.cancel();
            }
        };
        assert!(matches!(
            open_regular_controlled(
                &directory,
                OsStr::new("file"),
                VerificationControl::with_query_hook(deadline(), &cancel, &hook)
            ),
            Err(PrivateFileError::Identity(IdentityError::Verification(
                VerificationError::Cancelled
            )))
        ));
        assert_eq!(queries.get(), stop);
        assert_eq!(descriptors().unwrap(), before);
        assert_eq!(count.finish_counts().unwrap().entries, u64::from(stop >= 2));
    }
    for stop in 1..=3 {
        let queries = Cell::new(0);
        let deadline = Instant::now() + Duration::from_secs(1);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == stop {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            }
        };
        assert!(matches!(
            open_regular_controlled(
                &directory,
                OsStr::new("file"),
                VerificationControl::with_query_hook(deadline, &CancellationToken::new(), &hook)
            ),
            Err(PrivateFileError::Identity(IdentityError::Verification(
                VerificationError::TimedOut
            )))
        ));
        assert_eq!(queries.get(), stop);
    }
    let count = OpenCountScope::start().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(
        open_regular_controlled(
            &directory,
            OsStr::new("file"),
            VerificationControl::bounded(deadline(), &cancel)
        )
        .is_err()
    );
    assert!(
        open_regular_controlled(
            &directory,
            OsStr::new("file"),
            VerificationControl::bounded(Instant::now(), &CancellationToken::new())
        )
        .is_err()
    );
    assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
}

#[test]
fn native_private_open_refuses_same_inode_alias_retarget_and_preserves_native_failure_before_cancel()
 {
    for later_cancel in [false, true] {
        let scratch = Scratch::created("private-native-open-nofollow");
        let path = scratch.join("file");
        fs::write(&path, b"original").unwrap();
        let inode = fs::metadata(&path).unwrap().ino();
        let directory = Directory::open(&scratch).unwrap();
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let count = OpenCountScope::start().unwrap();
        let before = descriptors().unwrap();
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == 1 {
                fs::rename(&path, scratch.join("retired")).unwrap();
                symlink("retired", &path).unwrap();
            }
            if later_cancel && queries.get() == 2 {
                cancel.cancel();
            }
        };
        assert!(
            matches!(open_regular_controlled(&directory,OsStr::new("file"),VerificationControl::with_query_hook(deadline(),&cancel,&hook)),Err(PrivateFileError::Io(error)) if error.raw_os_error()==Some(libc::ELOOP))
        );
        assert_eq!(queries.get(), 2);
        assert_eq!(cancel.is_cancelled(), later_cancel);
        assert_eq!(descriptors().unwrap(), before);
        assert_eq!(count.finish_counts().unwrap().entries, 1);
        assert_eq!(fs::metadata(scratch.join("retired")).unwrap().ino(), inode);
    }
    let scratch = Scratch::created("private-native-open-native-first");
    let directory = Directory::open(&scratch).unwrap();
    let cancel = CancellationToken::new();
    assert!(
        matches!(open_regular_controlled(&directory,OsStr::new("missing"),VerificationControl::with_query_hook(deadline(),&cancel,&||cancel.cancel())),Err(PrivateFileError::Io(error)) if error.kind()==io::ErrorKind::NotFound)
    );
    assert!(cancel.is_cancelled());
}

#[test]
fn native_private_open_refuses_a_directory_substituted_after_stat_and_drops_the_candidate() {
    let scratch = Scratch::created("private-native-open-kind");
    let path = scratch.join("file");
    fs::write(&path, b"original").unwrap();
    let directory = Directory::open(&scratch).unwrap();
    let queries = Cell::new(0);
    let before = descriptors().unwrap();
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 1 {
            fs::rename(&path, scratch.join("retired")).unwrap();
            fs::create_dir(&path).unwrap();
        }
    };
    let count = OpenCountScope::start().unwrap();
    assert!(
        matches!(open_regular_controlled(&directory,OsStr::new("file"),VerificationControl::with_query_hook(deadline(),&CancellationToken::new(),&hook)),Err(PrivateFileError::Io(error)) if error.kind()==io::ErrorKind::InvalidInput)
    );
    assert_eq!(queries.get(), 3);
    assert_eq!(count.finish_counts().unwrap().entries, 1);
    assert_eq!(descriptors().unwrap(), before);
}
