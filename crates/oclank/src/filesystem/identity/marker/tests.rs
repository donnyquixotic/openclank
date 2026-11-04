use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::*;
use crate::fixture::Scratch;

fn ordinary(root: &Path) -> io::Result<()> {
    fs::create_dir_all(root.join(".git/objects"))?;
    fs::write(root.join(".git/HEAD"), b"head")?;
    fs::write(root.join(".git/config"), b"config")
}

#[test]
fn git_marker_observations_invalidate_any_new_entry_without_reclassifying_it() {
    let fixture = Scratch::created("marker-absence");
    let directory = DirectoryIdentity::open(&fixture).unwrap();
    let mut selected = GitMarker::open(&directory).unwrap();
    assert!(matches!(selected, GitMarker::Absent(_)));
    selected.recheck().unwrap();
    let path = fixture.join(".git");
    fs::write(&path, b"invalid pointer").unwrap();
    assert!(matches!(selected.recheck(), Err(MarkerError::Appeared)));
    fs::remove_file(&path).unwrap();
    symlink("missing", &path).unwrap();
    assert!(matches!(selected.recheck(), Err(MarkerError::Appeared)));
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(matches!(selected.recheck(), Err(MarkerError::Appeared)));
    fs::remove_dir(&path).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    assert!(matches!(selected.recheck(), Err(MarkerError::Appeared)));
    assert!(matches!(
        GitMarker::open(&directory),
        Err(MarkerError::WrongKind)
    ));
    fs::remove_file(&path).unwrap();
    selected.recheck().unwrap();
    assert!(matches!(selected, GitMarker::Absent(_)));
}

#[test]
fn git_marker_observations_keep_wrong_kind_and_broken_markers_distinct_from_absence() {
    let fixture = Scratch::created("marker-errors");
    let directory = DirectoryIdentity::open(&fixture).unwrap();
    let path = fixture.join(".git");
    symlink("missing", &path).unwrap();
    assert!(matches!(
        GitMarker::open(&directory),
        Err(MarkerError::WrongKind)
    ));
    fs::remove_file(&path).unwrap();
    ordinary(&fixture).unwrap();
    fs::rename(&path, fixture.join("real-git")).unwrap();
    symlink("real-git", &path).unwrap();
    assert!(matches!(
        GitMarker::open(&directory),
        Err(MarkerError::WrongKind)
    ));
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(matches!(
        GitMarker::open(&directory),
        Err(MarkerError::Ordinary(_))
    ));
    fs::remove_dir(&path).unwrap();
    for bytes in [b"invalid pointer".to_vec(), vec![b'x'; 8193]] {
        fs::write(&path, bytes).unwrap();
        assert!(matches!(
            GitMarker::open(&directory),
            Err(MarkerError::Linked(_))
        ));
    }
}

#[test]
fn git_marker_observations_select_and_recheck_the_original_ordinary_layout() {
    let fixture = Scratch::created("marker-ordinary");
    ordinary(&fixture).unwrap();
    let directory = DirectoryIdentity::open(&fixture).unwrap();
    let mut selected = GitMarker::open(&directory).unwrap();
    assert!(matches!(selected, GitMarker::Ordinary(_)));
    selected.recheck().unwrap();
    fs::write(fixture.join(".git/commondir"), b"..").unwrap();
    assert!(matches!(selected.recheck(), Err(MarkerError::Ordinary(_))));
}

#[test]
fn git_marker_observations_require_supported_reciprocal_linked_proof() {
    let fixture = Scratch::created("marker-linked");
    let main = fixture.join("main");
    let branch = fixture.join("branch");
    let private = main.join(".git/worktrees/branch");
    ordinary(&main).unwrap();
    fs::create_dir_all(&private).unwrap();
    fs::create_dir(&branch).unwrap();
    fs::write(
        branch.join(".git"),
        b"gitdir: ../main/.git/worktrees/branch",
    )
    .unwrap();
    fs::write(private.join("commondir"), b"../..").unwrap();
    fs::write(private.join("HEAD"), b"private ref").unwrap();
    fs::write(
        private.join("gitdir"),
        branch.join(".git").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    let directory = DirectoryIdentity::open(&branch).unwrap();
    let selected = GitMarker::open(&directory);
    #[cfg(target_os = "linux")]
    {
        let mut selected = selected.unwrap();
        assert!(matches!(selected, GitMarker::Linked(_)));
        selected.recheck().unwrap();
        fs::write(branch.join(".git"), b"changed pointer").unwrap();
        assert!(matches!(selected.recheck(), Err(MarkerError::Linked(_))));
    }
    #[cfg(target_os = "macos")]
    assert!(matches!(
        selected,
        Err(MarkerError::Linked(LinkedError::Backlink(
            super::super::metadata::target::BacklinkError::Identity(
                IdentityError::UnsupportedNativeIdentity
            )
        )))
    ));
}

#[test]
fn git_marker_observations_recheck_absences_original_directory_selection() {
    let fixture = Scratch::created("marker-absent-parent");
    let original = fixture.join("original");
    let other = fixture.join("other");
    let alias = fixture.join("alias");
    fs::create_dir(&original).unwrap();
    fs::create_dir(&other).unwrap();
    symlink(&original, &alias).unwrap();
    let directory = DirectoryIdentity::open(&alias).unwrap();
    let mut selected = GitMarker::open(&directory).unwrap();
    fs::remove_file(&alias).unwrap();
    symlink(&other, &alias).unwrap();
    assert!(selected.recheck().is_err());
    assert!(GitMarker::open(&directory).is_err());
}
