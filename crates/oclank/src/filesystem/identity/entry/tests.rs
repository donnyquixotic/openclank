use super::*;

mod open_count;
use crate::fixture::Scratch;
use std::fs;
use std::os::unix::fs::symlink;
use std::time::Duration;

mod continuation_controls;
mod controls;
mod lookup;
mod selection_controls;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn entry_selection_is_metadata_only_and_does_not_resolve_final_links() {
    let scratch = Scratch::created("entry-kinds");
    fs::write(scratch.join("file"), b"unread canary").unwrap();
    fs::create_dir(scratch.join("directory")).unwrap();
    rustix::fs::mkfifoat(rustix::fs::CWD, scratch.join("fifo"), Mode::RUSR).unwrap();
    symlink("missing", scratch.join("dangling")).unwrap();
    symlink("loop", scratch.join("loop")).unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for (name, kind) in [
        ("file", FileType::RegularFile),
        ("directory", FileType::Directory),
        ("fifo", FileType::Fifo),
        ("dangling", FileType::Symlink),
        ("loop", FileType::Symlink),
    ] {
        let selected = parent
            .select_entry(OsStr::new(name), &kernel, deadline(), &cancel)
            .unwrap();
        assert_eq!(selected.kind(), kind);
        assert_eq!(selected.entry_path(), scratch.join(name));
        assert!(
            rustix::fs::fcntl_getfl(selected.descriptor())
                .unwrap()
                .contains(OFlags::PATH | OFlags::NOFOLLOW)
        );
        assert!(
            rustix::io::fcntl_getfd(selected.descriptor())
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC)
        );
        let mut byte = [0];
        assert!(rustix::io::read(selected.descriptor(), &mut byte).is_err());
        selected.recheck(deadline(), &cancel).unwrap();
    }
}

#[test]
fn entry_selection_preserves_raw_names_and_rejects_malformed_or_missing_children() {
    let scratch = Scratch::created("entry-names");
    let name = OsString::from_vec(b"native-\xff ".to_vec());
    fs::write(scratch.join(&name), b"fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(&name, &kernel, deadline(), &cancel)
        .unwrap();
    assert_eq!(selected.entry_path().file_name(), Some(name.as_os_str()));
    selected.recheck(deadline(), &cancel).unwrap();
    for name in ["", ".", "..", "/", "/file", "a/b", "a/", "a\0b"] {
        assert!(matches!(
            parent.select_entry(OsStr::new(name), &kernel, deadline(), &cancel),
            Err(EntryError::InvalidName)
        ));
    }
    assert!(matches!(
        parent.select_entry(OsStr::new("missing"), &kernel, deadline(), &cancel),
        Err(EntryError::ChildMissing)
    ));
}

#[test]
fn entry_rechecks_refuse_same_byte_file_and_equal_target_link_replacements() {
    let scratch = Scratch::created("entry-replacements");
    fs::write(scratch.join("file"), b"same bytes").unwrap();
    symlink("missing", scratch.join("alias")).unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for name in ["file", "alias"] {
        let selected = parent
            .select_entry(OsStr::new(name), &kernel, deadline(), &cancel)
            .unwrap();
        fs::rename(scratch.join(name), scratch.join("retained")).unwrap();
        if name == "file" {
            fs::write(scratch.join(name), b"same bytes").unwrap();
        } else {
            symlink("missing", scratch.join(name)).unwrap();
        }
        assert!(matches!(
            selected.recheck(deadline(), &cancel),
            Err(EntryError::Changed)
        ));
        assert!(matches!(
            selected.check_descriptor(
                &open_entry(&parent, OsStr::new(name)).unwrap(),
                deadline(),
                &cancel
            ),
            Err(EntryError::Changed)
        ));
        fs::remove_file(scratch.join("retained")).unwrap();
    }
}

#[test]
fn entry_descriptor_names_are_checked_independently_of_object_metadata() {
    let scratch = Scratch::created("entry-original-name");
    fs::write(scratch.join("file"), b"fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let mut selected = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    fs::rename(scratch.join("file"), scratch.join("moved")).unwrap();
    symlink("moved", scratch.join("file")).unwrap();
    // Isolate pathname equality from metadata change detection.
    selected.metadata = rustix::fs::fstat(selected.descriptor()).unwrap();
    assert!(matches!(
        selected.check_descriptor(selected.descriptor(), deadline(), &cancel),
        Err(EntryError::Changed)
    ));
}

#[test]
fn entry_rechecks_retain_the_original_ambient_parent_before_and_after_named_observation() {
    let scratch = Scratch::created("entry-parent-alias");
    fs::create_dir(scratch.join("original")).unwrap();
    fs::create_dir(scratch.join("other")).unwrap();
    fs::write(scratch.join("original/file"), b"fixture").unwrap();
    symlink("original", scratch.join("parent")).unwrap();
    let parent = NativeDirectory::open(&scratch.join("parent")).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    let retarget = || {
        fs::remove_file(scratch.join("parent")).unwrap();
        symlink("other", scratch.join("parent")).unwrap();
        Ok(())
    };
    assert!(matches!(
        selected.recheck_with(deadline(), &cancel, retarget),
        Err(EntryError::Changed)
    ));
    assert!(matches!(
        selected.recheck(deadline(), &cancel),
        Err(EntryError::Changed)
    ));
    assert!(matches!(
        parent.select_entry(OsStr::new("file"), &kernel, deadline(), &cancel),
        Err(EntryError::Changed)
    ));
}

#[test]
fn entry_rechecks_refuse_mutation_between_named_observation_and_return() {
    let scratch = Scratch::created("entry-check-race");
    fs::write(scratch.join("file"), b"fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    assert!(matches!(
        selected.recheck_with(deadline(), &cancel, || {
            fs::write(scratch.join("file"), b"changed fixture").unwrap();
            Ok(())
        }),
        Err(EntryError::Changed)
    ));
    let selected = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    assert!(matches!(
        selected.recheck_with(deadline(), &cancel, || {
            fs::rename(scratch.join("file"), scratch.join("moved")).unwrap();
            fs::write(scratch.join("file"), b"changed fixture").unwrap();
            Ok(())
        }),
        Err(EntryError::Changed)
    ));
}

#[test]
fn entry_path_storage_uses_the_existing_bound_without_normalizing_native_bytes() {
    assert_eq!(
        entry_path(Path::new("/"), OsStr::new("file")).unwrap(),
        Path::new("/file")
    );
    assert_eq!(
        entry_path(Path::new("/native "), OsStr::new("file ")).unwrap(),
        Path::new("/native /file ")
    );
    let exact = "x".repeat(MAX_IDENTITY_PATH_BYTES - 1);
    assert_eq!(
        entry_path(Path::new("/"), OsStr::new(&exact))
            .unwrap()
            .as_os_str()
            .len(),
        MAX_IDENTITY_PATH_BYTES
    );
    let over = "x".repeat(MAX_IDENTITY_PATH_BYTES);
    assert_eq!(
        entry_path(Path::new("/"), OsStr::new(&over)),
        Err(EntryError::TooLong)
    );
}

#[test]
fn entry_results_are_withheld_on_cancellation_and_deadlines() {
    let scratch = Scratch::created("entry-cancel");
    fs::write(scratch.join("file"), b"fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    assert!(matches!(
        selected.recheck(Instant::now(), &cancel),
        Err(EntryError::TimedOut)
    ));
    assert!(matches!(
        parent.select_entry(OsStr::new("file"), &kernel, Instant::now(), &cancel),
        Err(EntryError::TimedOut)
    ));
    assert!(matches!(
        parent.select_entry(OsStr::new(".."), &kernel, Instant::now(), &cancel),
        Err(EntryError::TimedOut)
    ));
    assert!(matches!(
        selected.recheck_with(deadline(), &cancel, || {
            cancel.cancel();
            Ok(())
        }),
        Err(EntryError::Cancelled)
    ));
    assert!(matches!(
        selected.recheck(deadline(), &cancel),
        Err(EntryError::Cancelled)
    ));
    assert!(matches!(
        parent.select_entry(OsStr::new("file"), &kernel, deadline(), &cancel),
        Err(EntryError::Cancelled)
    ));
    assert!(matches!(
        parent.select_entry(OsStr::new(".."), &kernel, deadline(), &cancel),
        Err(EntryError::Cancelled)
    ));
}

#[test]
fn entry_errors_discard_source_messages_and_error_chains() {
    let marker = "canary-source-password";
    for error in [
        EntryError::from(io::Error::other(marker)),
        EntryError::from(IdentityError::Io(io::Error::other(marker))),
        EntryError::from(DescriptorNameError::from(io::Error::other(marker))),
    ] {
        assert!(!error.to_string().contains(marker));
        assert!(!format!("{error:?}").contains(marker));
        assert!(std::error::Error::source(&error).is_none());
    }
    assert_eq!(
        EntryError::from(IdentityError::Changed),
        EntryError::Changed
    );
    assert_eq!(
        EntryError::from(IdentityError::InvalidName),
        EntryError::InvalidName
    );
    for cause in [
        super::super::VerificationError::Cycle,
        super::super::VerificationError::MissingDependency,
    ] {
        assert_eq!(
            EntryError::from(IdentityError::Verification(cause)),
            EntryError::Parent
        );
    }
    assert_eq!(
        EntryError::from(IdentityError::Verification(
            super::super::VerificationError::Storage
        )),
        EntryError::Storage
    );
    for error in [
        IdentityError::Unrepresentable,
        IdentityError::UnsupportedNativeIdentity,
    ] {
        assert_eq!(EntryError::from(error), EntryError::Parent);
    }
    assert_eq!(
        EntryError::from(DescriptorNameError::Cancelled),
        EntryError::Cancelled
    );
    assert_eq!(
        EntryError::from(DescriptorNameError::TimedOut),
        EntryError::TimedOut
    );
}

#[test]
fn entry_directory_continuation_retains_parent_ownership_and_original_descendants() {
    let scratch = Scratch::created("entry-owned-directory");
    fs::create_dir(scratch.join("directory")).unwrap();
    fs::write(scratch.join("directory/file"), b"unread fixture").unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let (selected, missing) = {
        let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
        (
            parent
                .select_entry(OsStr::new("directory"), &kernel, deadline(), &cancel)
                .unwrap(),
            parent
                .select_missing_entry(OsStr::new("missing"), deadline(), &cancel)
                .unwrap(),
        )
    };
    selected.recheck(deadline(), &cancel).unwrap();
    missing.recheck(deadline(), &cancel).unwrap();
    let directory = selected.open_directory(deadline(), &cancel).unwrap();
    assert_eq!(directory.canonical_path(), scratch.join("directory"));
    let child = directory
        .select_entry(OsStr::new("file"), &kernel, deadline(), &cancel)
        .unwrap();
    assert_eq!(child.kind(), FileType::RegularFile);
    assert_eq!(child.entry_path(), scratch.join("directory/file"));
    drop(directory);
    drop(selected);
    child.recheck(deadline(), &cancel).unwrap();
    missing.recheck(deadline(), &cancel).unwrap();
}

#[test]
fn entry_directory_continuation_refuses_other_kinds_before_selecting_a_directory() {
    let scratch = Scratch::created("entry-directory-kinds");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    fs::create_dir(scratch.join("directory")).unwrap();
    symlink("directory", scratch.join("alias")).unwrap();
    rustix::fs::mkfifoat(rustix::fs::CWD, scratch.join("fifo"), Mode::RUSR).unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    for name in ["file", "alias", "fifo"] {
        let selected = parent
            .select_entry(OsStr::new(name), &kernel, deadline(), &cancel)
            .unwrap();
        assert!(matches!(
            selected.open_directory(deadline(), &cancel),
            Err(EntryError::WrongKind)
        ));
        assert!(matches!(
            selected.open_directory_with(deadline(), &cancel, || panic!(
                "wrong kind reached directory query"
            )),
            Err(EntryError::WrongKind)
        ));
        assert!(matches!(
            selected.open_directory_with(Instant::now(), &cancel, || panic!("expired query")),
            Err(EntryError::TimedOut)
        ));
        let stopped = CancellationToken::new();
        stopped.cancel();
        assert!(matches!(
            selected.open_directory_with(deadline(), &stopped, || panic!("cancelled query")),
            Err(EntryError::Cancelled)
        ));
    }
}

#[test]
fn entry_directory_continuation_never_adopts_an_unrelated_successful_reopen() {
    let scratch = Scratch::created("entry-directory-reopen");
    fs::create_dir(scratch.join("directory")).unwrap();
    fs::create_dir(scratch.join("other")).unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("directory"), &kernel, deadline(), &cancel)
        .unwrap();
    let other = NativeDirectory::open(&scratch.join("other")).unwrap();
    assert!(matches!(
        selected.open_directory_with(deadline(), &cancel, || Ok(other)),
        Err(EntryError::Changed)
    ));
    selected.recheck(deadline(), &cancel).unwrap();
    symlink("directory", scratch.join("candidate")).unwrap();
    let candidate = NativeDirectory::open(&scratch.join("candidate")).unwrap();
    fs::remove_file(scratch.join("candidate")).unwrap();
    symlink("other", scratch.join("candidate")).unwrap();
    assert!(matches!(
        selected.open_directory_with(deadline(), &cancel, || Ok(candidate)),
        Err(EntryError::Changed)
    ));
    assert!(matches!(
        selected.open_directory_with(deadline(), &cancel, || Err(EntryError::Io(
            io::ErrorKind::PermissionDenied
        ))),
        Err(EntryError::Io(io::ErrorKind::PermissionDenied))
    ));
    fs::rename(scratch.join("directory"), scratch.join("moved")).unwrap();
    fs::create_dir(scratch.join("directory")).unwrap();
    assert!(matches!(
        selected.open_directory(deadline(), &cancel),
        Err(EntryError::Changed)
    ));
}

#[test]
fn entry_directory_continuation_rechecks_after_selection_and_at_cancellation_boundaries() {
    let scratch = Scratch::created("entry-directory-checkpoints");
    fs::create_dir(scratch.join("directory")).unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_entry(OsStr::new("directory"), &kernel, deadline(), &cancel)
        .unwrap();
    assert!(matches!(
        selected.open_directory_with(Instant::now(), &cancel, || panic!(
            "expired query reached directory selection"
        )),
        Err(EntryError::TimedOut)
    ));
    assert!(matches!(
        selected.open_directory_with(deadline(), &cancel, || {
            let directory = parent.open_child(OsStr::new("directory"))?;
            fs::rename(scratch.join("directory"), scratch.join("moved")).unwrap();
            fs::create_dir(scratch.join("directory")).unwrap();
            Ok(directory)
        }),
        Err(EntryError::Changed)
    ));
    let selected = parent
        .select_entry(OsStr::new("directory"), &kernel, deadline(), &cancel)
        .unwrap();
    assert!(matches!(
        selected.open_directory_with(deadline(), &cancel, || {
            let directory = parent.open_child(OsStr::new("directory"))?;
            cancel.cancel();
            Ok(directory)
        }),
        Err(EntryError::Cancelled)
    ));
    assert!(matches!(
        selected.open_directory_with(deadline(), &cancel, || panic!(
            "cancelled query reached directory selection"
        )),
        Err(EntryError::Cancelled)
    ));
}
