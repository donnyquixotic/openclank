use std::fs;
use std::os::unix::fs::symlink;

use super::*;
use crate::fixture::Scratch;

#[test]
fn outside_authority_directories_refuse_equality_descendants_and_canonical_aliases() {
    let fixture = Scratch::created("outside-authority-containment");
    let repository = fixture.join("repository");
    let worktree = fixture.join("worktree");
    fs::create_dir_all(repository.join("nested")).unwrap();
    fs::create_dir_all(worktree.join("nested")).unwrap();
    symlink(repository.join("nested"), fixture.join("alias")).unwrap();
    let repository = DirectoryIdentity::open(&repository).unwrap();
    let worktree = DirectoryIdentity::open(&worktree).unwrap();
    for path in [
        fixture.join("repository"),
        fixture.join("repository/nested"),
        fixture.join("worktree"),
        fixture.join("worktree/nested"),
        fixture.join("alias"),
    ] {
        assert!(matches!(
            OutsideDirectory::open_existing(&path, &repository, &worktree),
            Err(OutsideError::InsideRepository)
        ));
    }
}

#[test]
fn outside_authority_directories_use_native_components_and_allow_safe_ancestor_namespaces() {
    let fixture = Scratch::created("outside-authority-components");
    fs::create_dir(fixture.join("repository")).unwrap();
    fs::create_dir(fixture.join("repository-copy")).unwrap();
    fs::create_dir(fixture.join("bindings")).unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("repository")).unwrap();
    OutsideDirectory::open_existing(&fixture.join("repository-copy"), &repository, &repository)
        .unwrap();
    let ancestor = OutsideDirectory::open_existing(&fixture, &repository, &repository).unwrap();
    ancestor
        .open_child(OsStr::new("bindings"))
        .unwrap()
        .recheck()
        .unwrap();
    assert!(matches!(
        ancestor.open_child(OsStr::new("repository")),
        Err(OutsideError::InsideRepository)
    ));
    assert!(ancestor.open_child(OsStr::new("bindings/child")).is_err());
}

#[test]
fn outside_authority_directories_refuse_fixed_namespace_collisions_and_links() {
    for name in ["bindings", "rules"] {
        let fixture = Scratch::created("outside-authority-namespace");
        fs::create_dir_all(fixture.join(name).join("worktrees")).unwrap();
        let repository = DirectoryIdentity::open(&fixture.join(name)).unwrap();
        let base = OutsideDirectory::open_existing(&fixture, &repository, &repository).unwrap();
        assert!(matches!(
            base.open_child(OsStr::new(name)),
            Err(OutsideError::InsideRepository)
        ));
        symlink(name, fixture.join("alias")).unwrap();
        assert!(base.open_child(OsStr::new("alias")).is_err());
    }
}

#[test]
fn outside_authority_directories_preserve_native_byte_names() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let fixture = Scratch::created("outside-authority-bytes");
    fs::create_dir(fixture.join("repository")).unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("repository")).unwrap();
    let name = OsString::from_vec(b"data-\xff".to_vec());
    fs::create_dir(fixture.join("data-�")).unwrap();
    match fs::create_dir(fixture.join(&name)) {
        Ok(()) => {
            let selected =
                OutsideDirectory::open_existing(&fixture.join(&name), &repository, &repository)
                    .unwrap();
            assert_eq!(
                selected.canonical_path().file_name(),
                Some(name.as_os_str())
            );
            selected.recheck().unwrap();
        }
        Err(error) => {
            assert_eq!(error.raw_os_error(), Some(libc::EILSEQ), "{error}");
            assert!(
                OutsideDirectory::open_existing(&fixture.join(&name), &repository, &repository)
                    .is_err()
            );
        }
    }
}

#[test]
fn outside_authority_directories_recheck_data_and_selected_root_aliases() {
    for replace in ["data-alias", "repository-alias", "worktree-alias"] {
        let fixture = Scratch::created("outside-authority-alias");
        for name in ["data", "repository", "worktree"] {
            fs::create_dir(fixture.join(name)).unwrap();
            symlink(name, fixture.join(format!("{name}-alias"))).unwrap();
        }
        let repository = DirectoryIdentity::open(&fixture.join("repository-alias")).unwrap();
        let worktree = DirectoryIdentity::open(&fixture.join("worktree-alias")).unwrap();
        let selected =
            OutsideDirectory::open_existing(&fixture.join("data-alias"), &repository, &worktree)
                .unwrap();
        let path = fixture.join(replace);
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(selected.recheck().is_err(), "{replace}");
        assert!(selected.open_child(OsStr::new("missing")).is_err());
    }
}

#[test]
fn outside_authority_directories_do_not_create_missing_paths_or_accept_wrong_kinds() {
    let fixture = Scratch::created("outside-authority-no-creation");
    fs::create_dir(fixture.join("repository")).unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("repository")).unwrap();
    let missing = fixture.join("missing");
    assert!(OutsideDirectory::open_existing(&missing, &repository, &repository).is_err());
    assert!(!missing.exists());
    fs::write(fixture.join("file"), b"not a directory").unwrap();
    assert!(
        OutsideDirectory::open_existing(&fixture.join("file"), &repository, &repository).is_err()
    );
}
