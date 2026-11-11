use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;

use oclank_core::record::{ContentHash, EditClass};
use oclank_core::tools::{Prepared as ReadPrepared, ReadBackend, ReadFailure, ReadTool};
use serde_json::json;

use super::super::super::Observation;
use super::super::super::tests::{repository, stop};
use super::super::{ContentError, RegularFileError, RepositoryReads, SelectionError, is_change};
use super::{changed_message, edit, failure, not_read_message, read};

/// Prepares and runs the read of `path` as a session does.
fn read_through_backend(reads: &RepositoryReads, path: &str) -> Result<String, ReadFailure> {
    let call = ReadTool::Read
        .validate(json!({"path": path}).as_object().unwrap())
        .unwrap();
    match ReadBackend::prepare(reads, &call, &reads.exclusions, &stop()) {
        ReadPrepared::Ready(read) => read.run(&stop()),
        ReadPrepared::Excluded => panic!("{path} is not excluded"),
    }
}

#[test]
fn a_failed_read_retires_the_earlier_observation() {
    let Some((scratch, reads)) = repository(&[("a.txt", b"text\n"), ("src/b.txt", b"text\n")])
    else {
        return;
    };
    let work = scratch.join("work");
    // A read that fails when it runs: the file is a link out of the
    // worktree by then.
    read(&reads, "a.txt");
    fs::rename(work.join("a.txt"), work.join("aside")).unwrap();
    symlink("../../outside", work.join("a.txt")).unwrap();
    assert!(read_through_backend(&reads, "a.txt").is_err());
    fs::remove_file(work.join("a.txt")).unwrap();
    fs::rename(work.join("aside"), work.join("a.txt")).unwrap();
    assert_eq!(
        failure(&reads, &edit("a.txt", "text", "new")),
        (Some(EditClass::Stale), not_read_message("a.txt"))
    );
    // A read that fails in preparation: its parent is a link out of the
    // worktree by then, and moving the directory leaves the file's own
    // stamp unchanged.
    read(&reads, "src/b.txt");
    fs::rename(work.join("src"), work.join("moved")).unwrap();
    symlink("../../outside", work.join("src")).unwrap();
    assert!(read_through_backend(&reads, "src/b.txt").is_err());
    fs::remove_file(work.join("src")).unwrap();
    fs::rename(work.join("moved"), work.join("src")).unwrap();
    assert_eq!(
        failure(&reads, &edit("src/b.txt", "text", "new")),
        (Some(EditClass::Stale), not_read_message("src/b.txt"))
    );
}

#[test]
fn a_change_the_acquisition_detects_is_a_change_since_the_read() {
    for change in [
        ContentError::Changed,
        ContentError::Selection(SelectionError::Changed),
        ContentError::Selection(SelectionError::Profile(RegularFileError::Changed)),
    ] {
        assert!(is_change(&change), "{change:?}");
    }
    assert!(!is_change(&ContentError::TooLarge));
    assert!(!is_change(&ContentError::Selection(SelectionError::Io(
        io::ErrorKind::PermissionDenied.into()
    ))));
}

#[test]
fn an_observation_whose_hash_differs_is_stale() {
    let Some((_scratch, reads)) = repository(&[("a.txt", b"text\n")]) else {
        return;
    };
    let stop = stop();
    let root = reads
        .reach
        .context
        .directory(stop.deadline(), stop.cancel())
        .unwrap();
    let selected = root
        .select_regular(OsStr::new("a.txt"), stop.deadline(), stop.cancel())
        .unwrap()
        .unwrap();
    // The same object with the same stamp but other bytes, which no change
    // on disk can leave behind, is still not what was read.
    let forged = Observation::new(selected.retain().unwrap(), ContentHash::of(b"other\n"));
    reads
        .observations()
        .unwrap()
        .record("a.txt".to_owned(), None, forged);
    let call = edit("a.txt", "text", "new");
    assert_eq!(
        failure(&reads, &call),
        (Some(EditClass::Stale), changed_message("a.txt"))
    );
    assert_eq!(
        failure(&reads, &call),
        (Some(EditClass::Stale), not_read_message("a.txt")),
        "a change found in the bytes retires the observation"
    );
}
