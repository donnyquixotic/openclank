use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::*;
use crate::filesystem::identity::context::descendants::tests::root;
use crate::filesystem::identity::context::tests::{Fixture, deadline};
use crate::filesystem::identity::procfs::Procfs;

fn worktree(fixture: &Fixture) -> PathBuf {
    PathBuf::from(fixture.discovery.worktree().recorded_path())
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
fn a_replacement_is_private_until_filled_and_then_has_the_original_access() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new("main", "branch").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let directory = root.directory(deadline(), &cancel).unwrap();
    let work = worktree(&fixture);
    fs::write(work.join("original"), b"old").unwrap();
    fs::set_permissions(work.join("original"), fs::Permissions::from_mode(0o640)).unwrap();
    let access = directory
        .select_regular(OsStr::new("original"), deadline(), &cancel)
        .unwrap()
        .unwrap()
        .access(&Procfs::open().unwrap(), deadline(), &cancel)
        .unwrap();
    let temporary = directory.create_temporary(Some(access)).unwrap();
    let staged = work.join(temporary.name());
    assert_eq!(
        mode(&staged),
        0o600,
        "private before any content is written"
    );
    assert_eq!(
        temporary.fill(b"new").unwrap(),
        Filled {
            given: Given::Exact,
            mode: 0o640,
        }
    );
    assert_eq!(mode(&staged), 0o640);
    directory
        .install_replacing(&temporary, OsStr::new("original"))
        .unwrap();
    assert_eq!(fs::read(work.join("original")).unwrap(), b"new");
    assert!(
        directory
            .holds_temporary(OsStr::new("original"), &temporary)
            .unwrap()
    );
    assert!(directory.lacks(temporary.name()).unwrap());
}

#[test]
fn a_creation_never_replaces_and_cleanup_removes_only_its_own_object() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new("main", "branch").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let directory = root.directory(deadline(), &cancel).unwrap();
    let work = worktree(&fixture);
    fs::write(work.join("taken"), b"racer").unwrap();
    let temporary = directory.create_temporary(None).unwrap();
    assert_eq!(temporary.fill(b"mine").unwrap().given, Given::Default);
    assert!(matches!(
        directory.install_new(&temporary, OsStr::new("taken")),
        Err(RenameError::Exists)
    ));
    assert_eq!(fs::read(work.join("taken")).unwrap(), b"racer");
    assert!(directory.keeps_temporary(&temporary).unwrap());
    // Another object put at the temporary's name is not removed.
    let staged = work.join(temporary.name());
    fs::remove_file(&staged).unwrap();
    fs::write(&staged, b"foreign").unwrap();
    assert!(!directory.keeps_temporary(&temporary).unwrap());
    assert!(!directory.remove_temporary(&temporary).unwrap());
    assert_eq!(fs::read(&staged).unwrap(), b"foreign");
    let own = directory.create_temporary(None).unwrap();
    assert!(directory.remove_temporary(&own).unwrap());
    assert!(directory.lacks(own.name()).unwrap());
}

#[test]
fn a_replaced_object_is_inspected_as_retired() {
    let cancel = CancellationToken::new();
    let fixture = Fixture::new("main", "branch").unwrap();
    let Some(root) = root(&fixture).unwrap() else {
        return;
    };
    let directory = root.directory(deadline(), &cancel).unwrap();
    let work = worktree(&fixture);
    fs::write(work.join("file"), b"old").unwrap();
    let selected = directory
        .select_regular(OsStr::new("file"), deadline(), &cancel)
        .unwrap()
        .unwrap();
    let old = selected.retain().unwrap();
    let access = selected
        .access(&Procfs::open().unwrap(), deadline(), &cancel)
        .unwrap();
    assert!(!old.retired().unwrap(), "still linked");
    let temporary = directory.create_temporary(Some(access)).unwrap();
    temporary.fill(b"new").unwrap();
    directory
        .install_replacing(&temporary, OsStr::new("file"))
        .unwrap();
    assert!(old.retired().unwrap());
}

#[test]
fn directories_are_created_once() {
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
}
