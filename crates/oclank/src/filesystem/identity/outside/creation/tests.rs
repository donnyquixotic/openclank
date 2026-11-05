use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;
use crate::fixture::Scratch;

fn roots(
    fixture: &Scratch,
) -> Result<(Arc<DirectoryIdentity>, Arc<DirectoryIdentity>), IdentityError> {
    fs::create_dir(fixture.join("repository"))?;
    fs::create_dir(fixture.join("worktree"))?;
    Ok((
        DirectoryIdentity::open(&fixture.join("repository"))?,
        DirectoryIdentity::open(&fixture.join("worktree"))?,
    ))
}

#[test]
fn private_authority_paths_create_all_missing_parents_and_reuse_without_replacement() {
    let fixture = Scratch::created("authority-path-create");
    let (repository, worktree) = roots(&fixture).unwrap();
    let path = fixture.join("data/bindings/worktrees");
    let selected = OutsideDirectory::create_private_path(&path, &repository, &worktree).unwrap();
    for name in ["data", "data/bindings", "data/bindings/worktrees"] {
        assert_eq!(
            fs::metadata(fixture.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    fs::write(path.join("unchanged"), b"retain this object").unwrap();
    let reused = OutsideDirectory::create_private_path(&path, &repository, &worktree).unwrap();
    assert_eq!(selected.canonical_path(), reused.canonical_path());
    assert!(
        super::super::super::same_directory(selected.native.directory(), reused.native.directory())
            .unwrap()
    );
    assert_eq!(
        fs::read(path.join("unchanged")).unwrap(),
        b"retain this object"
    );
    reused.sync_ancestors().unwrap();
}

#[test]
fn private_authority_paths_refuse_repository_and_worktree_descendants_before_creation() {
    let fixture = Scratch::created("authority-path-containment");
    let (repository, worktree) = roots(&fixture).unwrap();
    symlink("repository", fixture.join("repository-alias")).unwrap();
    for name in ["repository", "worktree", "repository-alias"] {
        let missing = fixture.join(name).join("new/bindings");
        assert!(matches!(
            OutsideDirectory::create_private_path(&missing, &repository, &worktree),
            Err(OutsideError::InsideRepository)
        ));
        assert!(!fixture.join(name).join("new").exists());
    }
}

#[test]
fn private_authority_paths_refuse_files_and_broken_links_without_creating_children() {
    let fixture = Scratch::created("authority-path-wrong-kind");
    let (repository, worktree) = roots(&fixture).unwrap();
    fs::write(fixture.join("file"), b"original").unwrap();
    symlink("absent", fixture.join("broken")).unwrap();
    for name in ["file", "broken"] {
        assert!(
            OutsideDirectory::create_private_path(
                &fixture.join(name).join("new"),
                &repository,
                &worktree
            )
            .is_err()
        );
        assert!(
            OutsideDirectory::create_private_path(&fixture.join(name), &repository, &worktree)
                .is_err()
        );
    }
    assert!(!fixture.join("absent").exists());
    assert_eq!(fs::read(fixture.join("file")).unwrap(), b"original");
    assert_eq!(
        fs::read_link(fixture.join("broken")).unwrap(),
        Path::new("absent")
    );
}

#[test]
fn private_authority_paths_retain_an_existing_ancestor_alias_after_creation() {
    let fixture = Scratch::created("authority-path-alias");
    let (repository, worktree) = roots(&fixture).unwrap();
    for name in ["original", "other"] {
        fs::create_dir(fixture.join(name)).unwrap();
    }
    let alias = fixture.join("alias");
    symlink("original", &alias).unwrap();
    let selected =
        OutsideDirectory::create_private_path(&alias.join("data/bindings"), &repository, &worktree)
            .unwrap();
    assert!(
        selected
            .canonical_path()
            .ends_with("original/data/bindings")
    );
    fs::remove_file(&alias).unwrap();
    symlink("other", &alias).unwrap();
    assert!(selected.recheck().is_err());
    assert!(selected.create_private_child(OsStr::new("new")).is_err());
    assert!(!fixture.join("original/data/bindings/new").exists());
    assert!(!fixture.join("other/data").exists());
}

#[test]
fn private_authority_paths_accept_existing_aliases_but_refuse_stale_roots_and_empty_input() {
    let fixture = Scratch::created("authority-path-existing");
    let (repository, worktree) = roots(&fixture).unwrap();
    fs::create_dir(fixture.join("data")).unwrap();
    symlink("data", fixture.join("data-alias")).unwrap();
    let selected =
        OutsideDirectory::create_private_path(&fixture.join("data-alias"), &repository, &worktree)
            .unwrap();
    assert!(selected.canonical_path().ends_with("data"));
    assert!(matches!(
        OutsideDirectory::create_private_path(Path::new(""), &repository, &worktree),
        Err(OutsideError::Identity(IdentityError::InvalidName))
    ));
    fs::rename(fixture.join("repository"), fixture.join("moved-repository")).unwrap();
    assert!(
        OutsideDirectory::create_private_path(&fixture.join("missing/new"), &repository, &worktree)
            .is_err()
    );
    assert!(!fixture.join("missing").exists());
}

#[test]
fn private_authority_paths_preserve_native_names_in_missing_parents() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let fixture = Scratch::created("authority-path-native");
    let (repository, worktree) = roots(&fixture).unwrap();
    let name = OsString::from_vec(b"data-\xff".to_vec());
    let path = fixture.join(&name).join("bindings");
    match OutsideDirectory::create_private_path(&path, &repository, &worktree) {
        Ok(selected) => {
            assert!(
                selected
                    .canonical_path()
                    .ends_with(Path::new(&name).join("bindings"))
            );
            selected.sync_ancestors().unwrap();
            assert!(!fixture.join("data-�").exists());
        }
        Err(OutsideError::Identity(IdentityError::Io(error))) => {
            assert_eq!(error.raw_os_error(), Some(libc::EILSEQ), "{error}");
            assert!(!fixture.join("data-�").exists());
        }
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn private_authority_paths_do_not_treat_other_io_failures_as_missing_parents() {
    use std::cell::Cell;

    let fixture = Scratch::created("authority-path-io-error");
    let (repository, worktree) = roots(&fixture).unwrap();
    let path = fixture.join("missing/child");
    for kind in [
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::Interrupted,
        io::ErrorKind::NotADirectory,
    ] {
        let calls = Cell::new(0);
        let result =
            OutsideDirectory::create_private_path_with(&path, &repository, &worktree, |observed| {
                assert_eq!(observed, path);
                calls.set(calls.get() + 1);
                Err(IdentityError::Io(kind.into()))
            });
        assert!(
            matches!(result, Err(OutsideError::Identity(IdentityError::Io(error))) if error.kind() == kind)
        );
        assert_eq!(calls.get(), 1);
        assert!(!fixture.join("missing").exists());
    }
}
