use super::*;

#[test]
fn whole_path_counter_includes_followed_directories_files_and_failed_native_lookups() {
    use crate::filesystem::identity::directory_open::counter::{OpenCountScope, OpenCounts};
    use std::os::unix::fs::symlink;
    let scratch = Scratch::created("whole-path-open-count");
    fs::create_dir(scratch.join("directory")).unwrap();
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    symlink("directory", scratch.join("alias")).unwrap();
    let scope = OpenCountScope::start().unwrap();
    for (name, kind) in [
        ("directory", rustix::fs::FileType::Directory),
        ("file", rustix::fs::FileType::RegularFile),
        ("alias", rustix::fs::FileType::Directory),
    ] {
        let fd = lookup(&scratch.join(name)).unwrap();
        assert_eq!(
            rustix::fs::FileType::from_raw_mode(rustix::fs::fstat(&fd).unwrap().st_mode),
            kind
        );
    }
    assert_eq!(
        lookup(&scratch.join("missing")).unwrap_err(),
        rustix::io::Errno::NOENT
    );
    assert_eq!(
        lookup(&scratch.join("file/child")).unwrap_err(),
        rustix::io::Errno::NOTDIR
    );
    assert_eq!(
        lookup(Path::new(OsStr::from_bytes(b"bad\0path"))).unwrap_err(),
        rustix::io::Errno::INVAL
    );
    let counts = scope.finish_counts().unwrap();
    assert_eq!(
        counts,
        OpenCounts {
            directories: 0,
            entries: 5
        }
    );
    assert_eq!(counts.directory_upper_bound(), 5);
}
use crate::fixture::Scratch;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

fn program(path: &Path) {
    fs::write(path, b"unread executable fixture").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o111)).unwrap();
}

#[test]
fn kernel_target_retains_metadata_only_direct_and_aliased_native_endpoints() {
    let scratch = Scratch::created("kernel-target");
    let name = OsString::from_vec(b"program-\xff".to_vec());
    program(&scratch.join(&name));
    symlink(&name, scratch.join("alias")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for source in [scratch.join(&name), scratch.join("alias")] {
        let target = KernelTarget::open(&source, &kernel, deadline(), &cancel).unwrap();
        assert_eq!(target.canonical_path(), scratch.join(&name));
        assert_eq!(target.source, source);
        assert!(
            rustix::fs::fcntl_getfl(&target.descriptor)
                .unwrap()
                .contains(OFlags::PATH)
        );
        assert!(
            rustix::io::fcntl_getfd(&target.descriptor)
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC)
        );
        let mut byte = [0];
        assert!(rustix::io::read(&target.descriptor, &mut byte).is_err());
        target.recheck(deadline(), &cancel).unwrap();
        target
            .check_endpoint(&lookup(&source).unwrap(), deadline(), &cancel)
            .unwrap();
    }
}

#[test]
fn kernel_target_wrong_kinds_access_and_failed_native_lookups_never_supply_absence() {
    let scratch = Scratch::created("kernel-target-failures");
    rustix::fs::mkfifoat(rustix::fs::CWD, scratch.join("fifo"), Mode::RUSR).unwrap();
    symlink("missing", scratch.join("dangling")).unwrap();
    symlink("loop", scratch.join("loop")).unwrap();
    fs::write(scratch.join("not-executable"), b"unread fixture").unwrap();
    fs::set_permissions(
        scratch.join("not-executable"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for path in [scratch.as_ref().to_owned(), scratch.join("fifo")] {
        assert!(matches!(
            KernelTarget::open(&path, &kernel, deadline(), &cancel),
            Err(KernelTargetError::Metadata(
                ExecutableMetadataError::WrongKind
            ))
        ));
    }
    assert!(matches!(
        KernelTarget::open(
            &scratch.join("not-executable"),
            &kernel,
            deadline(),
            &cancel
        ),
        Err(KernelTargetError::Metadata(ExecutableMetadataError::Io(
            io::ErrorKind::PermissionDenied
        )))
    ));
    for name in ["missing", "dangling"] {
        assert!(matches!(
            KernelTarget::open(&scratch.join(name), &kernel, deadline(), &cancel),
            Err(KernelTargetError::SourceMissing)
        ));
    }
    assert!(
        matches!(KernelTarget::open(&scratch.join("loop"), &kernel, deadline(), &cancel), Err(KernelTargetError::Lookup(kind)) if kind == io::Error::from(rustix::io::Errno::LOOP).kind())
    );
}

#[test]
fn kernel_target_canonical_equality_is_independent_of_equal_native_object_metadata() {
    let scratch = Scratch::created("kernel-target-canonical");
    program(&scratch.join("first"));
    fs::hard_link(scratch.join("first"), scratch.join("second")).unwrap();
    symlink("first", scratch.join("alias")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let target = KernelTarget::open(&scratch.join("alias"), &kernel, deadline(), &cancel).unwrap();
    fs::remove_file(scratch.join("alias")).unwrap();
    symlink("second", scratch.join("alias")).unwrap();
    let second = lookup(&scratch.join("second")).unwrap();
    target
        .metadata
        .recheck(&second, deadline(), &cancel)
        .unwrap();
    assert_eq!(
        target.check_endpoint(&second, deadline(), &cancel),
        Err(KernelTargetError::Changed)
    );
    assert_eq!(
        target.recheck(deadline(), &cancel),
        Err(KernelTargetError::Changed)
    );
}

#[test]
fn kernel_target_original_object_and_access_changes_cannot_be_adopted() {
    let scratch = Scratch::created("kernel-target-original");
    program(&scratch.join("program"));
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let target =
        KernelTarget::open(&scratch.join("program"), &kernel, deadline(), &cancel).unwrap();
    symlink("program", scratch.join("alias")).unwrap();
    let alias = KernelTarget::open(&scratch.join("alias"), &kernel, deadline(), &cancel).unwrap();
    fs::remove_file(scratch.join("alias")).unwrap();
    assert_eq!(
        alias.recheck(deadline(), &cancel),
        Err(KernelTargetError::Changed)
    );
    symlink("program", scratch.join("alias")).unwrap();
    program(&scratch.join("other"));
    assert!(matches!(
        KernelTarget::open_with(
            &scratch.join("alias"),
            &kernel,
            deadline(),
            &cancel,
            |path| {
                let selected = lookup(path)?;
                fs::remove_file(scratch.join("alias")).unwrap();
                symlink("other", scratch.join("alias")).unwrap();
                Ok(selected)
            }
        ),
        Err(KernelTargetError::Changed)
    ));
    fs::set_permissions(scratch.join("program"), fs::Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(
        target.recheck(deadline(), &cancel),
        Err(KernelTargetError::Metadata(ExecutableMetadataError::Io(
            io::ErrorKind::PermissionDenied
        )))
    ));
    fs::set_permissions(scratch.join("program"), fs::Permissions::from_mode(0o111)).unwrap();
    let target =
        KernelTarget::open(&scratch.join("program"), &kernel, deadline(), &cancel).unwrap();
    fs::rename(scratch.join("program"), scratch.join("retained")).unwrap();
    program(&scratch.join("program"));
    assert_eq!(
        target.recheck(deadline(), &cancel),
        Err(KernelTargetError::Changed)
    );
    assert_eq!(
        target.check_endpoint(
            &lookup(&scratch.join("program")).unwrap(),
            deadline(),
            &cancel
        ),
        Err(KernelTargetError::Metadata(
            ExecutableMetadataError::Changed
        ))
    );
}

#[test]
fn kernel_target_validates_original_input_and_preempts_queries_when_stopped_or_expired() {
    let scratch = Scratch::created("kernel-target-input");
    program(&scratch.join("program"));
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let target =
        KernelTarget::open(&scratch.join("program"), &kernel, deadline(), &cancel).unwrap();
    for path in [
        Path::new(""),
        Path::new("relative"),
        Path::new(OsStr::from_bytes(b"/canary\0source")),
    ] {
        assert_eq!(retain_source(path), Err(KernelTargetError::Invalid));
    }
    let exact = format!("/{}", "x".repeat(MAX_IDENTITY_PATH_BYTES - 1));
    assert_eq!(
        retain_source(Path::new(&exact)).unwrap().as_os_str().len(),
        MAX_IDENTITY_PATH_BYTES
    );
    let over = format!("/{exact}");
    assert_eq!(
        retain_source(Path::new(&over)),
        Err(KernelTargetError::TooLong)
    );
    assert!(matches!(
        KernelTarget::open(Path::new("relative"), &kernel, Instant::now(), &cancel),
        Err(KernelTargetError::TimedOut)
    ));
    assert_eq!(
        target.recheck(Instant::now(), &cancel),
        Err(KernelTargetError::TimedOut)
    );
    cancel.cancel();
    assert!(matches!(
        KernelTarget::open(Path::new("relative"), &kernel, deadline(), &cancel),
        Err(KernelTargetError::Cancelled)
    ));
    assert_eq!(
        target.recheck(deadline(), &cancel),
        Err(KernelTargetError::Cancelled)
    );
}

#[test]
fn kernel_target_errors_distinguish_initial_missing_from_changed_or_failed_evidence() {
    use rustix::io::Errno;

    assert_eq!(
        lookup_error(Errno::NOENT, LookupStage::Initial),
        KernelTargetError::SourceMissing
    );
    assert_eq!(
        lookup_error(Errno::NOENT, LookupStage::Recheck),
        KernelTargetError::Changed
    );
    for stage in [LookupStage::Initial, LookupStage::Recheck] {
        assert_eq!(
            lookup_error(Errno::ACCESS, stage),
            KernelTargetError::Lookup(io::ErrorKind::PermissionDenied)
        );
    }
    let marker = "canary-source-password";
    let errors = [
        KernelTargetError::from(ExecutableMetadataError::from(io::Error::other(marker))),
        KernelTargetError::from(DescriptorNameError::from(io::Error::other(marker))),
        KernelTargetError::from(DescriptorNameError::Io(io::ErrorKind::NotFound)),
        KernelTargetError::from(ExecutableMetadataError::Io(io::ErrorKind::NotFound)),
    ];
    for error in errors {
        assert_ne!(error, KernelTargetError::SourceMissing);
        assert!(std::error::Error::source(&error).is_none());
        assert!(!error.to_string().contains(marker));
        assert!(!format!("{error:?}").contains(marker));
    }
}
