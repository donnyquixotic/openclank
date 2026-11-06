use super::*;
use crate::fixture::Scratch;
use oclank_core::record::MAX_IDENTITY_PATH_BYTES;
use rustix::fs::Mode;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::symlink;
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn missing_entry_retains_exact_native_names_and_refuses_later_appearance() {
    let scratch = Scratch::created("missing-entry-name");
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let name = OsString::from_vec(b"missing-\xff ".to_vec());
    let cancel = CancellationToken::new();
    let selected = parent
        .select_missing_entry(&name, deadline(), &cancel)
        .unwrap();
    assert_eq!(selected.name(), name);
    selected.recheck(deadline(), &cancel).unwrap();
    fs::write(scratch.join(&name), b"unread fixture").unwrap();
    assert_eq!(
        selected.recheck(deadline(), &cancel),
        Err(EntryError::Changed)
    );
    assert_eq!(selected.name(), name);
}

fn plant(path: &std::path::Path, kind: usize) {
    match kind {
        0 => fs::write(path, b"unread fixture").unwrap(),
        1 => fs::create_dir(path).unwrap(),
        2 => rustix::fs::mkfifoat(rustix::fs::CWD, path, Mode::RUSR).unwrap(),
        3 => symlink("missing", path).unwrap(),
        4 => symlink(path.file_name().unwrap(), path).unwrap(),
        5 => symlink("target", path).unwrap(),
        _ => unreachable!(),
    }
}

#[test]
fn missing_entry_refuses_present_kinds_and_changes_between_absence_queries() {
    let scratch = Scratch::created("missing-entry-present");
    fs::write(scratch.join("target"), b"unread target").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let cancel = CancellationToken::new();
    for kind in 0..6 {
        let name = format!("entry-{kind}");
        let selected = parent
            .select_missing_entry(OsStr::new(&name), deadline(), &cancel)
            .unwrap();
        assert_eq!(
            selected.recheck_with(deadline(), &cancel, || {
                plant(&scratch.join(&name), kind);
                Ok(())
            }),
            Err(EntryError::Changed)
        );
        assert!(matches!(
            parent.select_missing_entry(OsStr::new(&name), deadline(), &cancel),
            Err(EntryError::Changed)
        ));
        assert_eq!(
            selected.recheck_with(deadline(), &cancel, || panic!(
                "present child reached a later absence query"
            )),
            Err(EntryError::Changed)
        );
    }
}

#[test]
fn missing_entry_accepts_only_native_enoent_without_reclassifying_other_errors() {
    use rustix::io::Errno;

    assert_eq!(absence(&Err(Errno::NOENT)), Ok(()));
    for error in [
        Errno::ACCESS,
        Errno::NOTDIR,
        Errno::NOMEM,
        Errno::LOOP,
        Errno::IO,
        Errno::OPNOTSUPP,
    ] {
        assert_eq!(
            absence(&Err(error)),
            Err(EntryError::Io(io::Error::from(error).kind()))
        );
    }
    let scratch = Scratch::created("missing-entry-native-result");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    assert_eq!(
        absence(&open_entry(&parent, OsStr::new("file"))),
        Err(EntryError::Changed)
    );
}

#[test]
fn missing_entry_retains_original_parent_even_when_both_parents_have_no_child() {
    let scratch = Scratch::created("missing-entry-parent");
    fs::create_dir(scratch.join("original")).unwrap();
    fs::create_dir(scratch.join("other")).unwrap();
    symlink("original", scratch.join("parent")).unwrap();
    let parent = NativeDirectory::open(&scratch.join("parent")).unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_missing_entry(OsStr::new("missing"), deadline(), &cancel)
        .unwrap();
    assert_eq!(
        selected.recheck_with(deadline(), &cancel, || {
            fs::remove_file(scratch.join("parent")).unwrap();
            symlink("other", scratch.join("parent")).unwrap();
            Ok(())
        }),
        Err(EntryError::Changed)
    );
    assert_eq!(
        selected.recheck(deadline(), &cancel),
        Err(EntryError::Changed)
    );
    assert!(matches!(
        parent.select_missing_entry(OsStr::new("missing"), deadline(), &cancel),
        Err(EntryError::Changed)
    ));
}

#[test]
fn missing_entry_validates_single_names_and_existing_complete_path_bound() {
    let scratch = Scratch::created("missing-entry-bound");
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let cancel = CancellationToken::new();
    for name in ["", ".", "..", "/", "/file", "a/b", "a/", "a\0b"] {
        assert!(matches!(
            parent.select_missing_entry(OsStr::new(name), deadline(), &cancel),
            Err(EntryError::InvalidName)
        ));
    }
    let over = "x".repeat(MAX_IDENTITY_PATH_BYTES);
    assert!(matches!(
        parent.select_missing_entry(OsStr::new(&over), deadline(), &cancel),
        Err(EntryError::TooLong)
    ));
}

#[test]
fn missing_entry_cancellation_and_deadlines_preempt_queries_and_return() {
    let scratch = Scratch::created("missing-entry-cancel");
    let parent = NativeDirectory::open(scratch.as_ref()).unwrap();
    let cancel = CancellationToken::new();
    let selected = parent
        .select_missing_entry(OsStr::new("missing"), deadline(), &cancel)
        .unwrap();
    assert_eq!(
        selected.recheck(Instant::now(), &cancel),
        Err(EntryError::TimedOut)
    );
    assert!(matches!(
        parent.select_missing_entry(OsStr::new(".."), Instant::now(), &cancel),
        Err(EntryError::TimedOut)
    ));
    assert_eq!(
        selected.recheck_with(deadline(), &cancel, || {
            cancel.cancel();
            Ok(())
        }),
        Err(EntryError::Cancelled)
    );
    assert_eq!(
        selected.recheck(deadline(), &cancel),
        Err(EntryError::Cancelled)
    );
    assert!(matches!(
        parent.select_missing_entry(OsStr::new(".."), deadline(), &cancel),
        Err(EntryError::Cancelled)
    ));
}

mod controls;
