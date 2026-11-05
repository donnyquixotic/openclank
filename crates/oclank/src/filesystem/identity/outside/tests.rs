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
            selected.sync_all().unwrap();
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

#[test]
fn private_authority_children_create_private_directories_and_reuse_existing_objects() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let fixture = Scratch::created("private-authority-create");
    fs::create_dir(fixture.join("repository")).unwrap();
    fs::create_dir(fixture.join("data")).unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("repository")).unwrap();
    let base =
        OutsideDirectory::open_existing(&fixture.join("data"), &repository, &repository).unwrap();
    let child = base.create_private_child(OsStr::new("bindings")).unwrap();
    let metadata = fs::metadata(child.canonical_path()).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o077, 0);
    fs::write(child.canonical_path().join("sentinel"), b"unchanged").unwrap();
    let reused = base.create_private_child(OsStr::new("bindings")).unwrap();
    assert_eq!(
        fs::metadata(reused.canonical_path()).unwrap().ino(),
        metadata.ino()
    );
    assert_eq!(
        fs::read(reused.canonical_path().join("sentinel")).unwrap(),
        b"unchanged"
    );
    reused.recheck().unwrap();
}

#[test]
fn private_authority_children_refuse_escape_names_before_creating_any_entry() {
    let fixture = Scratch::created("private-authority-no-escape");
    fs::create_dir(fixture.join("repository")).unwrap();
    fs::create_dir_all(fixture.join("data/nested")).unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("repository")).unwrap();
    let base =
        OutsideDirectory::open_existing(&fixture.join("data"), &repository, &repository).unwrap();
    for name in [
        OsStr::new(""),
        OsStr::new("."),
        OsStr::new(".."),
        OsStr::new("../escape"),
        OsStr::new("nested/escape"),
        fixture.join("absolute-escape").as_os_str(),
    ] {
        assert!(matches!(
            base.create_private_child(name),
            Err(OutsideError::Identity(IdentityError::InvalidName))
        ));
    }
    assert!(!fixture.join("escape").exists());
    assert!(!fixture.join("absolute-escape").exists());
    assert!(!fixture.join("data/nested/escape").exists());
}

#[test]
fn private_authority_children_refuse_colliding_namespaces_and_existing_links_or_files() {
    let fixture = Scratch::created("private-authority-kinds");
    fs::create_dir(fixture.join("bindings")).unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("bindings")).unwrap();
    let base = OutsideDirectory::open_existing(&fixture, &repository, &repository).unwrap();
    assert!(matches!(
        base.create_private_child(OsStr::new("bindings")),
        Err(OutsideError::InsideRepository)
    ));
    fs::create_dir(fixture.join("real")).unwrap();
    symlink("real", fixture.join("alias")).unwrap();
    symlink("missing", fixture.join("dangling")).unwrap();
    fs::write(fixture.join("file"), b"untouched").unwrap();
    for name in ["alias", "dangling", "file"] {
        assert!(base.create_private_child(OsStr::new(name)).is_err());
    }
    assert_eq!(fs::read(fixture.join("file")).unwrap(), b"untouched");
}

#[test]
fn private_authority_children_preserve_opaque_native_names() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let fixture = Scratch::created("private-authority-byte-child");
    fs::create_dir(fixture.join("repository")).unwrap();
    fs::create_dir(fixture.join("data")).unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("repository")).unwrap();
    let base =
        OutsideDirectory::open_existing(&fixture.join("data"), &repository, &repository).unwrap();
    fs::create_dir(fixture.join("data/child-�")).unwrap();
    let name = OsString::from_vec(b"child-\xff".to_vec());
    match base.create_private_child(&name) {
        Ok(child) => {
            assert_eq!(child.canonical_path().file_name(), Some(name.as_os_str()));
            child.recheck().unwrap();
        }
        Err(OutsideError::Identity(IdentityError::Io(error))) => {
            assert_eq!(error.raw_os_error(), Some(libc::EILSEQ), "{error}");
        }
        Err(error) => panic!("unexpected native child refusal: {error}"),
    }
}

#[test]
fn private_authority_children_refuse_stale_base_aliases_before_creation() {
    let fixture = Scratch::created("private-authority-stale-base");
    fs::create_dir(fixture.join("repository")).unwrap();
    fs::create_dir(fixture.join("data")).unwrap();
    fs::create_dir(fixture.join("other")).unwrap();
    symlink("data", fixture.join("alias")).unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("repository")).unwrap();
    let base =
        OutsideDirectory::open_existing(&fixture.join("alias"), &repository, &repository).unwrap();
    fs::remove_file(fixture.join("alias")).unwrap();
    symlink("other", fixture.join("alias")).unwrap();
    assert!(base.create_private_child(OsStr::new("new")).is_err());
    assert!(!fixture.join("data/new").exists());
    assert!(!fixture.join("other/new").exists());
}

#[test]
fn private_authority_children_validate_before_attempting_creation_io() {
    use std::cell::Cell;

    let fixture = Scratch::created("private-authority-before-io");
    fs::create_dir(fixture.join("bindings")).unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("bindings")).unwrap();
    let base = OutsideDirectory::open_existing(&fixture, &repository, &repository).unwrap();
    for name in ["../escape", "bindings"] {
        let attempted = Cell::new(false);
        let result = base.create_private_child_with(OsStr::new(name), |_, _| {
            attempted.set(true);
            Err(io::ErrorKind::PermissionDenied.into())
        });
        assert!(result.is_err());
        assert!(!attempted.get());
    }
}

#[test]
fn private_authority_children_recheck_original_alias_after_creation() {
    let fixture = Scratch::created("private-authority-after-io");
    for name in ["repository", "data", "other"] {
        fs::create_dir(fixture.join(name)).unwrap();
    }
    let alias = fixture.join("alias");
    symlink("data", &alias).unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("repository")).unwrap();
    let base = OutsideDirectory::open_existing(&alias, &repository, &repository).unwrap();
    let result = base.create_private_child_with(OsStr::new("new"), |directory, name| {
        create_private_directory(directory, name)?;
        fs::remove_file(&alias)?;
        symlink("other", &alias)
    });
    assert!(result.is_err());
    assert_eq!(fs::read_link(&alias).unwrap(), Path::new("other"));
    assert!(fixture.join("data/new").is_dir());
    assert!(!fixture.join("other/new").exists());
}

#[test]
fn private_authority_children_propagate_creation_errors_instead_of_reusing() {
    let fixture = Scratch::created("private-authority-create-error");
    fs::create_dir(fixture.join("repository")).unwrap();
    fs::create_dir_all(fixture.join("data/existing")).unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("repository")).unwrap();
    let base =
        OutsideDirectory::open_existing(&fixture.join("data"), &repository, &repository).unwrap();
    let result = base.create_private_child_with(OsStr::new("existing"), |_, _| {
        Err(io::ErrorKind::PermissionDenied.into())
    });
    assert!(
        matches!(result, Err(OutsideError::Identity(IdentityError::Io(error))) if error.kind() == io::ErrorKind::PermissionDenied)
    );
}

#[test]
fn checked_directory_sync_preserves_outside_repository_and_worktree_bindings() {
    let fixture = Scratch::created("outside-checked-directory-sync");
    for name in ["repository", "worktree", "data"] {
        fs::create_dir(fixture.join(name)).unwrap();
    }
    let alias = fixture.join("worktree-alias");
    symlink("worktree", &alias).unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("repository")).unwrap();
    let worktree = DirectoryIdentity::open(&alias).unwrap();
    let selected =
        OutsideDirectory::open_existing(&fixture.join("data"), &repository, &worktree).unwrap();
    selected.sync_all().unwrap();
    fs::remove_file(&alias).unwrap();
    fs::create_dir(&alias).unwrap();
    assert!(selected.sync_all().is_err());
}

#[test]
fn checked_directory_sync_rechecks_repository_and_worktree_after_sync_io() {
    for changed in ["repository-alias", "worktree-alias"] {
        let fixture = Scratch::created("outside-checked-directory-after-sync");
        for name in ["repository", "worktree", "data"] {
            fs::create_dir(fixture.join(name)).unwrap();
            symlink(name, fixture.join(format!("{name}-alias"))).unwrap();
        }
        let repository = DirectoryIdentity::open(&fixture.join("repository-alias")).unwrap();
        let worktree = DirectoryIdentity::open(&fixture.join("worktree-alias")).unwrap();
        let selected =
            OutsideDirectory::open_existing(&fixture.join("data"), &repository, &worktree).unwrap();
        let alias = fixture.join(changed);
        let result = selected.sync_with(|native| {
            native.sync_all()?;
            fs::remove_file(&alias)?;
            fs::create_dir(&alias)?;
            Ok(())
        });
        assert!(result.is_err(), "{changed}");
        assert!(alias.is_dir());
    }
}
