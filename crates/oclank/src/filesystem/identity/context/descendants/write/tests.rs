use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use super::*;
use crate::filesystem::identity::context::descendants::tests::root;
use crate::filesystem::identity::context::tests::{Fixture, deadline};

fn worktree(fixture: &Fixture) -> PathBuf {
    PathBuf::from(fixture.discovery.worktree().recorded_path())
}

#[test]
fn a_temporary_is_installed_only_where_nothing_is() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new("main", "branch").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let directory = root.directory(deadline(), &cancel).unwrap();
    let work = worktree(&fixture);
    fs::write(work.join("taken"), b"racer").unwrap();
    let temporary = directory.create_temporary(b"mine", Some(0o640)).unwrap();
    assert!(!directory.lacks_temporary(&temporary).unwrap());
    assert!(matches!(
        directory.install_new(&temporary, OsStr::new("taken")),
        Err(NoReplaceError::Exists)
    ));
    assert_eq!(fs::read(work.join("taken")).unwrap(), b"racer");
    directory
        .install_new(&temporary, OsStr::new("free"))
        .unwrap();
    assert!(directory.lacks_temporary(&temporary).unwrap());
    assert_eq!(fs::read(work.join("free")).unwrap(), b"mine");
    let mode = fs::metadata(work.join("free"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o640);
    let selected = directory
        .select_regular(OsStr::new("free"), deadline(), &cancel)
        .unwrap()
        .unwrap();
    assert!(
        selected
            .is_temporary(&temporary, deadline(), &cancel)
            .unwrap()
    );
}

#[test]
fn a_replacement_retires_the_old_object_unwritten() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new("main", "branch").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let directory = root.directory(deadline(), &cancel).unwrap();
    let work = worktree(&fixture);
    fs::write(work.join("file"), b"old").unwrap();
    let old = directory
        .select_regular(OsStr::new("file"), deadline(), &cancel)
        .unwrap()
        .unwrap()
        .retain()
        .unwrap();
    let kept = File::open(work.join("file")).unwrap();
    let temporary = directory.create_temporary(b"new", None).unwrap();
    directory
        .install_replacing(&temporary, OsStr::new("file"))
        .unwrap();
    assert_eq!(fs::read(work.join("file")).unwrap(), b"new");
    assert!(old.lost_one_link().unwrap());
    let mut previous = Vec::new();
    io::Read::read_to_end(&mut &kept, &mut previous).unwrap();
    assert_eq!(previous, b"old", "the old object's bytes are untouched");
}

#[test]
fn directories_are_created_once_and_temporaries_removed() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new("main", "branch").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let directory = root.directory(deadline(), &cancel).unwrap();
    let work = worktree(&fixture);
    assert!(directory.create_directory(OsStr::new("made")).unwrap());
    assert!(!directory.create_directory(OsStr::new("made")).unwrap());
    assert!(work.join("made").is_dir());
    directory.sync(deadline(), &cancel).unwrap();
    let temporary = directory.create_temporary(b"x", None).unwrap();
    directory.remove_temporary(&temporary).unwrap();
    assert!(directory.lacks_temporary(&temporary).unwrap());
}
