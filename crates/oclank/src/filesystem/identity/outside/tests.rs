use super::*;
use crate::fixture::Scratch;
use std::fs;
use std::os::unix::fs::symlink;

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
