use super::*;
use crate::fixture::Scratch;
use std::os::fd::AsRawFd as _;
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn procfs_evidence_proves_original_kernel_objects_and_owned_file_reopening() {
    let procfs = Procfs::open().unwrap();
    procfs.recheck().unwrap();
    let source = procfs.open_evidence().unwrap();
    assert!(
        rustix::fs::fcntl_getfl(&source.metadata)
            .unwrap()
            .contains(OFlags::PATH | OFlags::NOFOLLOW)
    );
    assert!(
        rustix::io::fcntl_getfd(&source.metadata)
            .unwrap()
            .contains(rustix::io::FdFlags::CLOEXEC)
    );
    assert!(
        !rustix::fs::fcntl_getfl(&source.readable)
            .unwrap()
            .contains(OFlags::PATH)
    );
    assert_ne!(source.metadata.as_raw_fd(), source.readable.as_raw_fd());
    same_object(&source.metadata, &source.readable).unwrap();
    procfs.recheck_evidence(&source).unwrap();
}

#[test]
fn procfs_evidence_refuses_missing_mount_identity_and_preserves_native_values() {
    use rustix::fs::{AtFlags, StatxFlags};
    let procfs = Procfs::open().unwrap();
    let mut metadata =
        rustix::fs::statx(&procfs.root, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID).unwrap();
    metadata.stx_mask |= StatxFlags::MNT_ID.bits();
    metadata.stx_mnt_id = u64::MAX;
    metadata.stx_dev_major = u32::MAX;
    metadata.stx_dev_minor = 19;
    assert_eq!(
        native::mount_identity(&metadata).unwrap(),
        MountIdentity {
            id: u64::MAX,
            major: u32::MAX,
            minor: 19
        }
    );
    metadata.stx_mask &= !StatxFlags::MNT_ID.bits();
    assert!(matches!(
        native::mount_identity(&metadata),
        Err(ProcfsError::Unsupported)
    ));
}

#[test]
fn procfs_evidence_rechecks_each_original_held_directory() {
    let fixture = Scratch::created("procfs-changed-holder");
    for index in 0..3 {
        let mut procfs = Procfs::open().unwrap();
        let fake = Dir::open_ambient_dir(fixture.as_ref(), cap_std::ambient_authority()).unwrap();
        match index {
            0 => procfs.root = fake,
            1 => procfs.process = fake,
            2 => procfs.descriptors = fake,
            _ => unreachable!(),
        }
        assert!(matches!(procfs.recheck(), Err(ProcfsError::Unsupported)));
    }
}

#[test]
fn procfs_evidence_refuses_lookalike_trees_before_evidence_reads() {
    let fixture = Scratch::created("procfs-lookalike");
    std::fs::create_dir_all(fixture.join("self/fd")).unwrap();
    std::fs::write(fixture.join("self/mountinfo"), b"private-canary").unwrap();
    let fake = Dir::open_ambient_dir(fixture.as_ref(), cap_std::ambient_authority()).unwrap();
    let scope = directory_open::counter::OpenCountScope::start().unwrap();
    let error = Procfs::from_root(fake).err().unwrap();
    assert!(matches!(error, ProcfsError::Unsupported));
    assert_eq!(scope.finish().unwrap(), 0);
    assert!(!format!("{error:?} {error}").contains("private-canary"));
}

#[test]
fn procfs_evidence_requires_exact_native_mount_kind_and_object() {
    let procfs = Procfs::open().unwrap();
    for wanted in [
        MountIdentity {
            id: procfs.mount.id ^ 1,
            ..procfs.mount
        },
        MountIdentity {
            major: procfs.mount.major ^ 1,
            ..procfs.mount
        },
        MountIdentity {
            minor: procfs.mount.minor ^ 1,
            ..procfs.mount
        },
    ] {
        assert!(matches!(
            directory(&procfs.root, wanted),
            Err(ProcfsError::Changed)
        ));
    }
    assert!(matches!(
        regular(&procfs.root, procfs.mount),
        Err(ProcfsError::WrongKind)
    ));
    let source = procfs
        .select_evidence(VerificationControl::unbounded())
        .unwrap();
    assert!(matches!(
        directory(&source, procfs.mount),
        Err(ProcfsError::WrongKind)
    ));
    same_object(&procfs.root, &procfs.root).unwrap();
    assert!(matches!(
        same_object(&procfs.root, &procfs.process),
        Err(ProcfsError::Changed)
    ));
}

#[test]
fn procfs_evidence_checks_cancellation_and_deadline_before_and_during_acquisition() {
    let procfs = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let scope = directory_open::counter::OpenCountScope::start().unwrap();
    assert!(matches!(
        procfs.read_table(procfs.mount, deadline(), &cancel),
        Err(ProcfsError::Cancelled)
    ));
    assert!(matches!(
        procfs.read_table(procfs.mount, Instant::now(), &CancellationToken::new()),
        Err(ProcfsError::TimedOut)
    ));
    assert_eq!(scope.finish().unwrap(), 0);
    let absent = MountIdentity {
        id: u64::MAX,
        major: u32::MAX,
        minor: u32::MAX,
    };
    for stop in [2, 3, 4, 5] {
        let mut checkpoints = 0;
        let result = procfs.read_checked(absent, || {
            checkpoints += 1;
            if checkpoints == stop {
                Err(ProcfsError::Cancelled)
            } else {
                Ok(())
            }
        });
        assert!(matches!(result, Err(ProcfsError::Cancelled)));
        assert_eq!(checkpoints, stop);
    }
}

#[test]
fn procfs_evidence_queries_fresh_views_and_refuses_unsupported_root_aliases() {
    use crate::filesystem::identity::{
        name_profile::{NameProfileError, directory_mount},
        native::NativeDirectory,
    };
    let fixture = Scratch::created("procfs-root-view");
    let root = NativeDirectory::open(fixture.as_ref()).unwrap();
    let wanted = match directory_mount(&root) {
        Ok(wanted) => wanted,
        Err(NameProfileError::Unsupported) => return,
        Err(error) => panic!("native fixture query failed: {error}"),
    };
    let procfs = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for _ in 0..2 {
        match procfs.read_table(wanted, deadline(), &cancel) {
            Ok(entry) => {
                assert_eq!(entry.mount, wanted);
                assert!(entry.mount_point.starts_with(b"/"));
            }
            Err(ProcfsError::Table(MountTableError::Ambiguous | MountTableError::Subtree)) => {}
            Err(error) => panic!("kernel fixture query failed: {error}"),
        }
    }
}

struct ObservedReader {
    source: io::Cursor<&'static [u8]>,
    fail_at_end: bool,
    reads: usize,
}

impl Read for ObservedReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.reads += 1;
        let len = self.source.read(buffer)?;
        if len == 0 && self.fail_at_end {
            Err(io::ErrorKind::BrokenPipe.into())
        } else {
            Ok(len)
        }
    }
}

#[test]
fn procfs_evidence_requires_real_eof_and_preserves_stream_errors() {
    let wanted = MountIdentity {
        id: 77,
        major: 8,
        minor: 3,
    };
    let mut reader = ObservedReader {
        source: io::Cursor::new(b"77 1 8:3 / /work rw - ext4 x rw\n"),
        fail_at_end: true,
        reads: 0,
    };
    let error = read_complete_table(&mut reader, wanted, &mut || Ok(()))
        .err()
        .unwrap();
    assert!(
        matches!(error, ProcfsError::Io(ref error) if error.kind() == io::ErrorKind::BrokenPipe)
    );
    assert_eq!(reader.reads, 2);
    let mut reader = ObservedReader {
        source: io::Cursor::new(b"77 1 8:3 / /work rw - ext4 x rw"),
        fail_at_end: false,
        reads: 0,
    };
    assert!(matches!(
        read_complete_table(&mut reader, wanted, &mut || Ok(())),
        Err(ProcfsError::Table(MountTableError::Malformed))
    ));
}

#[test]
fn procfs_evidence_checks_each_read_before_processing_or_releasing_data() {
    let wanted = MountIdentity {
        id: 77,
        major: 8,
        minor: 3,
    };
    for (stop, prefix, expected_reads) in [
        (1, b"private-canary".as_slice(), 0),
        (2, b"private-canary".as_slice(), 1),
        (4, b"77 1 8:3 / /work rw - ext4 x rw\n".as_slice(), 2),
    ] {
        let mut reader = ObservedReader {
            source: io::Cursor::new(prefix),
            fail_at_end: false,
            reads: 0,
        };
        let mut calls = 0;
        let result = read_complete_table(&mut reader, wanted, &mut || {
            calls += 1;
            if calls == stop {
                Err(ProcfsError::Cancelled)
            } else {
                Ok(())
            }
        });
        assert!(matches!(result, Err(ProcfsError::Cancelled)));
        assert_eq!(reader.reads, expected_reads);
    }
}

#[test]
fn procfs_directory_opens_count_actual_constructor_and_fresh_original_rechecks() {
    use crate::filesystem::identity::directory_open::counter::OpenCountScope;

    let scope = OpenCountScope::start().unwrap();
    let procfs = Procfs::open().unwrap();
    assert_eq!(scope.finish().unwrap(), 6);
    for held in [&procfs.root, &procfs.process, &procfs.descriptors] {
        assert!(
            rustix::fs::fcntl_getfl(held)
                .unwrap()
                .contains(OFlags::PATH | OFlags::DIRECTORY)
        );
        assert!(
            rustix::io::fcntl_getfd(held)
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC)
        );
        assert!(rustix::io::read(held, &mut [0]).is_err());
        directory(held, procfs.mount).unwrap();
    }
    for _ in 0..2 {
        let scope = OpenCountScope::start().unwrap();
        procfs.recheck().unwrap();
        assert_eq!(scope.finish().unwrap(), 3);
    }
}

#[test]
fn procfs_directory_opens_preserve_follow_and_nofollow_and_count_failed_native_calls() {
    use crate::filesystem::identity::directory_open::counter::OpenCountScope;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;

    let scratch = Scratch::created("procfs-directory-open-modes");
    std::fs::create_dir_all(scratch.join("target/fd")).unwrap();
    symlink("target", scratch.join("self")).unwrap();
    symlink("fd", scratch.join("target/alias")).unwrap();
    let root = directory_open::ambient(&scratch).unwrap().0;
    let scope = OpenCountScope::start().unwrap();
    let process = directory_open::followed_child(&root, OsStr::new("self")).unwrap();
    let descriptors = directory_open::nofollow_child(&process, OsStr::new("fd")).unwrap();
    assert!(directory_open::nofollow_child(&root, OsStr::new("self")).is_err());
    assert!(directory_open::nofollow_child(&process, OsStr::new("alias")).is_err());
    assert!(directory_open::followed_child(&root, OsStr::new("missing")).is_err());
    assert!(directory_open::nofollow_child(&root, OsStr::from_bytes(b"bad\0name")).is_err());
    assert_eq!(scope.finish().unwrap(), 5);
    assert_eq!(
        rustix::fs::fstat(&descriptors).unwrap().st_mode & 0o170_000,
        0o040_000
    );
    assert!(matches!(
        Procfs::from_root(root),
        Err(ProcfsError::Unsupported)
    ));
}

#[test]
fn procfs_directory_opens_exclude_regular_evidence_selections_and_keep_complete_fresh_reads() {
    use crate::filesystem::identity::directory_open::counter::OpenCountScope;

    let procfs = Procfs::open().unwrap();
    let scope = OpenCountScope::start().unwrap();
    let source = procfs.open_evidence().unwrap();
    assert_eq!(scope.finish().unwrap(), 12);
    let scope = OpenCountScope::start().unwrap();
    procfs.recheck_evidence(&source).unwrap();
    assert_eq!(scope.finish().unwrap(), 6);
    let scope = OpenCountScope::start().unwrap();
    let entry = procfs
        .read_table(procfs.mount, deadline(), &CancellationToken::new())
        .unwrap();
    assert_eq!(entry.mount, procfs.mount);
    assert_eq!(scope.finish().unwrap(), 6);
}

#[test]
fn procfs_directory_opens_reject_other_real_kernel_objects_at_each_original_guard() {
    use crate::filesystem::identity::directory_open::counter::OpenCountScope;

    for index in 0..3 {
        let mut procfs = Procfs::open().unwrap();
        match index {
            0 => procfs.root = procfs.process.try_clone().unwrap(),
            1 => procfs.process = procfs.descriptors.try_clone().unwrap(),
            2 => procfs.descriptors = procfs.process.try_clone().unwrap(),
            _ => unreachable!(),
        }
        let scope = OpenCountScope::start().unwrap();
        assert!(matches!(procfs.recheck(), Err(ProcfsError::Changed)));
        assert_eq!(scope.finish().unwrap(), index + 1);
    }
}

mod controls;

mod table;
