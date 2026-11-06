use super::*;
use rustix::io::Errno;

#[test]
fn child_lookup_stage_distinguishes_initial_noent_from_parent_and_kernel_failures() {
    assert_eq!(
        lookup_error(Errno::NOENT, LookupStage::Initial),
        EntryError::ChildMissing
    );
    assert_eq!(
        lookup_error(Errno::NOENT, LookupStage::Recheck),
        EntryError::Changed
    );
    for stage in [LookupStage::Initial, LookupStage::Recheck] {
        for error in [
            Errno::ACCESS,
            Errno::NOTDIR,
            Errno::LOOP,
            Errno::IO,
            Errno::NOMEM,
        ] {
            assert_eq!(
                lookup_error(error, stage),
                EntryError::Io(io::Error::from(error).kind())
            );
        }
    }
    assert_eq!(
        EntryError::from(IdentityError::Io(io::Error::from(io::ErrorKind::NotFound))),
        EntryError::Io(io::ErrorKind::NotFound)
    );
    assert_eq!(
        EntryError::from(DescriptorNameError::Io(io::ErrorKind::NotFound)),
        EntryError::Kernel(DescriptorNameError::Io(io::ErrorKind::NotFound))
    );
    assert!(std::error::Error::source(&EntryError::ChildMissing).is_none());
}

#[test]
fn child_lookup_stage_preserves_live_missing_parent_failure_without_ordinary_absence() {
    let scratch = Scratch::created("child-lookup-parent-missing");
    fs::create_dir(scratch.join("parent")).unwrap();
    let parent = NativeDirectory::open(&scratch.join("parent")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    assert!(matches!(
        parent.select_entry(OsStr::new("child"), &kernel, deadline(), &cancel),
        Err(EntryError::ChildMissing)
    ));
    fs::remove_dir(scratch.join("parent")).unwrap();
    assert!(matches!(
        parent.select_entry(OsStr::new("child"), &kernel, deadline(), &cancel),
        Err(EntryError::Io(io::ErrorKind::NotFound))
    ));
    assert!(matches!(
        parent.select_missing_entry(OsStr::new("child"), deadline(), &cancel),
        Err(EntryError::Io(io::ErrorKind::NotFound))
    ));
}

#[test]
fn child_lookup_stage_recheck_query_failures_never_become_initial_child_missing() {
    let scratch = Scratch::created("child-lookup-recheck");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    for (error, expected) in [
        (Errno::NOENT, EntryError::Changed),
        (
            Errno::ACCESS,
            EntryError::Io(io::ErrorKind::PermissionDenied),
        ),
    ] {
        assert_eq!(
            selected.recheck_with_query(
                deadline(),
                &cancel,
                || Err(error),
                || panic!("failed named lookup reached later observation")
            ),
            Err(expected)
        );
    }
    selected.recheck(deadline(), &cancel).unwrap();
}
