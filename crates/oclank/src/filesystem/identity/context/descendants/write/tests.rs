use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::*;
use crate::filesystem::identity::context::descendants::tests::root;
use crate::filesystem::identity::context::tests::{Fixture, deadline};

fn worktree(fixture: &Fixture) -> PathBuf {
    PathBuf::from(fixture.discovery.worktree().recorded_path())
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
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
    fs::write(work.join("original"), b"old").unwrap();
    fs::set_permissions(work.join("original"), fs::Permissions::from_mode(0o640)).unwrap();
    let original = directory
        .select_regular(OsStr::new("original"), deadline(), &cancel)
        .unwrap()
        .unwrap()
        .retain()
        .unwrap();
    let temporary = directory.create_temporary(Some(&original)).unwrap();
    let staged = work.join(temporary.name());
    assert_eq!(
        mode(&staged),
        0o600,
        "private before any content is written"
    );
    temporary.fill(b"mine").unwrap();
    assert_eq!(mode(&staged), 0o640);
    assert!(matches!(
        directory.install_new(&temporary, OsStr::new("taken")),
        Err(RenameError::Exists)
    ));
    assert_eq!(fs::read(work.join("taken")).unwrap(), b"racer");
    directory
        .install_new(&temporary, OsStr::new("free"))
        .unwrap();
    assert!(!staged.exists());
    assert_eq!(fs::read(work.join("free")).unwrap(), b"mine");
    assert!(
        directory
            .holds_temporary(OsStr::new("free"), &temporary)
            .unwrap()
    );
    assert!(
        !directory
            .holds_temporary(OsStr::new("taken"), &temporary)
            .unwrap()
    );
    directory.withdraw(&temporary, OsStr::new("free")).unwrap();
    assert!(
        staged.exists() && !work.join("free").exists(),
        "withdrawn to its name"
    );
}

#[test]
fn an_exchange_keeps_the_old_object_unwritten_until_it_is_removed() {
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
    let temporary = directory.create_temporary(None).unwrap();
    temporary.fill(b"new").unwrap();
    directory.exchange(&temporary, OsStr::new("file")).unwrap();
    assert_eq!(fs::read(work.join("file")).unwrap(), b"new");
    assert!(
        directory.temporary_holds(&temporary, &old).unwrap(),
        "the old object is kept at the temporary's name"
    );
    assert!(!old.lost_one_link().unwrap());
    assert!(
        !directory.remove_temporary(&temporary).unwrap(),
        "the temporary's name no longer holds the engine's own object"
    );
    assert!(directory.remove_displaced(&temporary, &old).unwrap());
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
    let temporary = directory.create_temporary(None).unwrap();
    directory.remove_temporary(&temporary).unwrap();
    assert!(!work.join(temporary.name()).exists());
}
