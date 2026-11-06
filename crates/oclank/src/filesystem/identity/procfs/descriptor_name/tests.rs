use super::*;
use crate::fixture::Scratch;
use cap_std::fs::Dir;
use rustix::fs::{Mode, OFlags};
use std::cell::{Cell, RefCell};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn metadata(path: &Path) -> OwnedFd {
    rustix::fs::openat(
        rustix::fs::CWD,
        path,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap()
}

#[test]
fn descriptor_names_query_owned_metadata_objects_through_verified_kernel_directories() {
    let fixture = Scratch::created("descriptor-names");
    std::fs::write(fixture.join("file"), b"unread-canary").unwrap();
    std::fs::create_dir(fixture.join("directory")).unwrap();
    std::os::unix::fs::symlink("file", fixture.join("alias")).unwrap();
    let parent = std::fs::canonicalize(fixture.as_ref()).unwrap();
    let procfs = Procfs::open().unwrap();
    for name in ["file", "directory", "alias"] {
        let fd = metadata(&fixture.join(name));
        assert_eq!(
            procfs
                .descriptor_name(&fd, deadline(), &CancellationToken::new())
                .unwrap(),
            parent.join(name)
        );
        assert!(
            rustix::fs::fcntl_getfl(&fd)
                .unwrap()
                .contains(OFlags::PATH | OFlags::NOFOLLOW)
        );
        assert!(
            rustix::io::fcntl_getfd(&fd)
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC)
        );
    }
}

#[test]
fn descriptor_names_preserve_native_bytes_and_do_not_assert_original_path_binding() {
    let fixture = Scratch::created("descriptor-name-bytes");
    let name = OsString::from_vec(b"native-\xff".to_vec());
    let path = fixture.join(&name);
    std::fs::write(&path, b"").unwrap();
    let original = std::fs::canonicalize(&path).unwrap();
    let fd = metadata(&path);
    let procfs = Procfs::open().unwrap();
    assert_eq!(
        procfs
            .descriptor_name(&fd, deadline(), &CancellationToken::new())
            .unwrap(),
        original
    );
    let renamed = fixture.join("renamed");
    std::fs::rename(&path, &renamed).unwrap();
    let current = procfs
        .descriptor_name(&fd, deadline(), &CancellationToken::new())
        .unwrap();
    assert_eq!(current, std::fs::canonicalize(&renamed).unwrap());
    assert_ne!(current, original);
}

#[test]
fn descriptor_names_refuse_replaced_or_lookalike_kernel_holders() {
    let fixture = Scratch::created("descriptor-name-lookalike");
    std::fs::write(fixture.join("file"), b"").unwrap();
    let fd = metadata(&fixture.join("file"));
    for index in 0..3 {
        let mut procfs = Procfs::open().unwrap();
        let fake = Dir::open_ambient_dir(fixture.as_ref(), cap_std::ambient_authority()).unwrap();
        match index {
            0 => procfs.root = fake,
            1 => procfs.process = fake,
            2 => procfs.descriptors = fake,
            _ => unreachable!(),
        }
        assert_eq!(
            procfs.descriptor_name(&fd, deadline(), &CancellationToken::new()),
            Err(DescriptorNameError::Unsupported)
        );
    }
}

#[test]
fn descriptor_names_reject_truncation_and_nonpath_bytes_without_lossy_projection() {
    let mut boundary = vec![b'a'; MAX_IDENTITY_PATH_BYTES];
    boundary[0] = b'/';
    assert_eq!(
        decode_name(&boundary).unwrap(),
        PathBuf::from(OsString::from_vec(boundary.clone()))
    );
    boundary.push(b'a');
    assert_eq!(decode_name(&boundary), Err(DescriptorNameError::TooLong));
    for length in [MAX_IDENTITY_PATH_BYTES, MAX_IDENTITY_PATH_BYTES + 1] {
        let mut target = vec![b'a'; length];
        target[0] = b'/';
        let result = read_name(|buffer| {
            let copied = target.len().min(buffer.len());
            buffer[..copied].copy_from_slice(&target[..copied]);
            Ok(copied)
        });
        if length == MAX_IDENTITY_PATH_BYTES {
            assert_eq!(result.unwrap(), PathBuf::from(OsString::from_vec(target)));
        } else {
            assert_eq!(result, Err(DescriptorNameError::TooLong));
        }
    }
    for bytes in [b"".as_slice(), b"relative", b"socket:[123]", b"/a\0b"] {
        assert_eq!(
            decode_name(bytes),
            Err(DescriptorNameError::Unrepresentable)
        );
    }
    assert_eq!(
        decode_name(b"/a\xff").unwrap(),
        PathBuf::from(OsString::from_vec(b"/a\xff".to_vec()))
    );
}

#[test]
fn descriptor_names_query_a_long_kernel_name_and_refuse_an_overbound_name() {
    let fixture = Scratch::created("descriptor-name-boundary");
    let native_length = MAX_IDENTITY_PATH_BYTES - 1;
    let mut expected = std::fs::canonicalize(fixture.as_ref()).unwrap();
    let mut directory =
        Dir::open_ambient_dir(fixture.as_ref(), cap_std::ambient_authority()).unwrap();
    while native_length - expected.as_os_str().as_bytes().len() > 256 {
        let name = "a".repeat(128);
        directory.create_dir(&name).unwrap();
        directory = directory.open_dir(&name).unwrap();
        expected.push(name);
    }
    if native_length - expected.as_os_str().as_bytes().len() >= 255 {
        directory.create_dir("a").unwrap();
        directory = directory.open_dir("a").unwrap();
        expected.push("a");
    }
    let leaf = "x".repeat(native_length - expected.as_os_str().as_bytes().len() - 1);
    drop(directory.create(&leaf).unwrap());
    let fd = rustix::fs::openat(
        &directory,
        &leaf,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    expected.push(&leaf);
    assert_eq!(expected.as_os_str().as_bytes().len(), native_length);
    let procfs = Procfs::open().unwrap();
    assert_eq!(
        procfs
            .descriptor_name(&fd, deadline(), &CancellationToken::new())
            .unwrap(),
        expected
    );
    directory
        .rename(&leaf, &directory, format!("{leaf}xx"))
        .unwrap();
    assert!(matches!(
        procfs.descriptor_name(&fd, deadline(), &CancellationToken::new()),
        Err(DescriptorNameError::TooLong | DescriptorNameError::Io(io::ErrorKind::InvalidFilename))
    ));
}

#[test]
fn descriptor_names_bracket_candidate_read_with_original_kernel_and_checkpoint_checks() {
    let trace = RefCell::new(Vec::new());
    let candidate = observe_name(
        || {
            trace.borrow_mut().push("read");
            Ok(PathBuf::from("/candidate"))
        },
        || {
            trace.borrow_mut().push("kernel");
            Ok(())
        },
        || {
            trace.borrow_mut().push("checkpoint");
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(candidate, Path::new("/candidate"));
    assert_eq!(
        trace.borrow().as_slice(),
        [
            "checkpoint",
            "kernel",
            "checkpoint",
            "read",
            "checkpoint",
            "kernel",
            "checkpoint"
        ]
    );
    for fail_at in [1, 2] {
        let checks = Cell::new(0);
        let reads = Cell::new(0);
        let result = observe_name(
            || {
                reads.set(reads.get() + 1);
                Ok(PathBuf::from("/candidate"))
            },
            || {
                checks.set(checks.get() + 1);
                if checks.get() == fail_at {
                    Err(DescriptorNameError::Changed)
                } else {
                    Ok(())
                }
            },
            || Ok(()),
        );
        assert_eq!(result, Err(DescriptorNameError::Changed));
        assert_eq!(reads.get(), u32::from(fail_at == 2));
    }
    let checks = Cell::new(0);
    let result = observe_name(
        || Err(DescriptorNameError::Io(io::ErrorKind::PermissionDenied)),
        || {
            checks.set(checks.get() + 1);
            Ok(())
        },
        || Ok(()),
    );
    assert_eq!(
        result,
        Err(DescriptorNameError::Io(io::ErrorKind::PermissionDenied))
    );
    assert_eq!(checks.get(), 1);
}

#[test]
fn descriptor_names_withhold_candidates_at_every_cancellation_and_deadline_boundary() {
    let fixture = Scratch::created("descriptor-name-cancel");
    let procfs = Procfs::open().unwrap();
    let fd = metadata(fixture.as_ref());
    let scope =
        crate::filesystem::identity::directory_open::counter::OpenCountScope::start().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(
        procfs.descriptor_name(&fd, deadline(), &cancel),
        Err(DescriptorNameError::Cancelled)
    );
    assert_eq!(
        procfs.descriptor_name(&fd, Instant::now(), &CancellationToken::new()),
        Err(DescriptorNameError::TimedOut)
    );
    assert_eq!(scope.finish().unwrap(), 0);
    for failure in [
        DescriptorNameError::Cancelled,
        DescriptorNameError::TimedOut,
    ] {
        for fail_at in 1..=4 {
            let checks = Cell::new(0);
            let result = observe_name(
                || Ok(PathBuf::from("/candidate")),
                || Ok(()),
                || {
                    checks.set(checks.get() + 1);
                    if checks.get() == fail_at {
                        Err(failure)
                    } else {
                        Ok(())
                    }
                },
            );
            assert_eq!(result, Err(failure));
        }
    }
}

#[test]
fn descriptor_names_keep_only_fixed_error_causes_without_library_sources() {
    let marker = "canary-source-password";
    let overflow = Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err();
    for error in [
        DescriptorNameError::from(overflow),
        DescriptorNameError::from(io::Error::other(marker)),
        DescriptorNameError::from(ProcfsError::Io(io::Error::other(marker))),
        DescriptorNameError::from(ProcfsError::Changed),
        DescriptorNameError::from(ProcfsError::Unsupported),
        DescriptorNameError::from(ProcfsError::WrongKind),
        DescriptorNameError::from(ProcfsError::Cancelled),
        DescriptorNameError::from(ProcfsError::TimedOut),
    ] {
        for text in [error.to_string(), format!("{error:?}")] {
            assert!(!text.contains(marker));
            assert!(!text.contains("canary"));
        }
        assert!(std::error::Error::source(&error).is_none());
    }
}

mod controls;
