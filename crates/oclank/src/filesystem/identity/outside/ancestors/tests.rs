use std::cell::Cell;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::fixture::Scratch;

fn selected_directory(fixture: &Scratch) -> Result<OutsideDirectory, OutsideError> {
    for name in ["repository", "worktree", "data"] {
        fs::create_dir(fixture.join(name)).map_err(IdentityError::from)?;
        symlink(name, fixture.join(format!("{name}-alias"))).map_err(IdentityError::from)?;
    }
    let repository = DirectoryIdentity::open(&fixture.join("repository-alias"))?;
    let worktree = DirectoryIdentity::open(&fixture.join("worktree-alias"))?;
    OutsideDirectory::open_existing(&fixture.join("data-alias"), &repository, &worktree)
}

fn expected_paths(selected: &OutsideDirectory) -> Vec<PathBuf> {
    selected
        .canonical_path()
        .ancestors()
        .map(Path::to_owned)
        .collect()
}

#[test]
fn checked_ancestor_sync_synchronizes_new_and_reused_private_namespaces() {
    let fixture = Scratch::created("ancestor-sync-real");
    let selected = selected_directory(&fixture).unwrap();
    let bindings = selected
        .create_private_child(OsStr::new("bindings"))
        .unwrap();
    let worktrees = bindings
        .create_private_child(OsStr::new("worktrees"))
        .unwrap();
    worktrees.sync_ancestors().unwrap();
    let reused = selected
        .open_child(OsStr::new("bindings"))
        .unwrap()
        .open_child(OsStr::new("worktrees"))
        .unwrap();
    reused.sync_ancestors().unwrap();
    assert_eq!(worktrees.canonical_path(), reused.canonical_path());
}

#[test]
fn checked_ancestor_sync_visits_every_checked_object_from_leaf_through_root() {
    let fixture = Scratch::created("ancestor-sync-order");
    let selected = selected_directory(&fixture).unwrap();
    let leaf = selected
        .create_private_child(OsStr::new("bindings"))
        .unwrap()
        .create_private_child(OsStr::new("worktrees"))
        .unwrap();
    let mut visited = Vec::new();
    leaf.sync_ancestors_with(|native| {
        visited.push(native.canonical_path().to_owned());
        native.sync_all()
    })
    .unwrap();
    assert_eq!(visited, expected_paths(&leaf));
    assert_eq!(visited.last().unwrap(), Path::new("/"));
}

#[test]
fn checked_ancestor_sync_stops_at_each_failure_and_retries_the_entire_chain() {
    let fixture = Scratch::created("ancestor-sync-failure");
    let selected = selected_directory(&fixture).unwrap();
    let expected = expected_paths(&selected);
    for fail_at in 0..expected.len() {
        let mut visited = Vec::new();
        let result = selected.sync_ancestors_with(|native| {
            visited.push(native.canonical_path().to_owned());
            if visited.len() == fail_at + 1 {
                Err(IdentityError::Io(io::ErrorKind::PermissionDenied.into()))
            } else {
                native.sync_all()
            }
        });
        assert!(
            matches!(result, Err(OutsideError::Identity(IdentityError::Io(error)))
            if error.kind() == io::ErrorKind::PermissionDenied)
        );
        assert_eq!(visited, expected[..=fail_at]);
        let mut retried = Vec::new();
        selected
            .sync_ancestors_with(|native| {
                retried.push(native.canonical_path().to_owned());
                native.sync_all()
            })
            .unwrap();
        assert_eq!(retried, expected);
    }
}

#[test]
fn checked_ancestor_sync_refuses_changed_original_selections_before_any_sync() {
    for changed in ["repository-alias", "worktree-alias", "data-alias"] {
        let fixture = Scratch::created("ancestor-sync-before");
        let selected = selected_directory(&fixture).unwrap();
        let alias = fixture.join(changed);
        fs::remove_file(&alias).unwrap();
        fs::create_dir(&alias).unwrap();
        let calls = Cell::new(0);
        assert!(
            selected
                .sync_ancestors_with(|_| {
                    calls.set(calls.get() + 1);
                    Ok(())
                })
                .is_err()
        );
        assert_eq!(calls.get(), 0, "{changed}");
    }
}

#[test]
fn checked_ancestor_sync_refuses_alias_changes_during_leaf_or_root_sync() {
    for changed in ["repository-alias", "worktree-alias", "data-alias"] {
        for at_root in [false, true] {
            let fixture = Scratch::created("ancestor-sync-during");
            let selected = selected_directory(&fixture).unwrap();
            let alias = fixture.join(changed);
            let mut changed_once = false;
            let mut calls = 0;
            let result = selected.sync_ancestors_with(|native| {
                calls += 1;
                native.sync_all()?;
                if !changed_once && (native.canonical_path().parent().is_none() == at_root) {
                    fs::remove_file(&alias)?;
                    fs::create_dir(&alias)?;
                    changed_once = true;
                }
                Ok(())
            });
            assert!(changed_once, "{changed}, root={at_root}");
            assert!(result.is_err(), "{changed}, root={at_root}");
            assert_eq!(
                calls,
                if at_root {
                    expected_paths(&selected).len()
                } else {
                    1
                }
            );
        }
    }
}

#[test]
fn checked_ancestor_sync_rechecks_already_synced_children_after_the_root() {
    let fixture = Scratch::created("ancestor-sync-final-child");
    let selected = selected_directory(&fixture).unwrap();
    let leaf = selected
        .create_private_child(OsStr::new("bindings"))
        .unwrap();
    let path = leaf.canonical_path().to_owned();
    let mut changed = false;
    let result = leaf.sync_ancestors_with(|native| {
        native.sync_all()?;
        if native.canonical_path().parent().is_none() {
            fs::rename(&path, path.with_file_name("moved"))?;
            fs::create_dir(&path)?;
            changed = true;
        }
        Ok(())
    });
    assert!(changed);
    assert!(result.is_err());
    assert!(selected.recheck().is_ok());
}

#[test]
fn checked_ancestor_sync_preserves_native_byte_names() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let fixture = Scratch::created("ancestor-sync-native-name");
    let selected = selected_directory(&fixture).unwrap();
    let name = OsString::from_vec(b"bindings-\xff".to_vec());
    match selected.create_private_child(&name) {
        Ok(leaf) => {
            assert_eq!(leaf.canonical_path(), selected.canonical_path().join(&name));
            leaf.sync_ancestors().unwrap();
        }
        Err(OutsideError::Identity(IdentityError::Io(error))) => {
            assert_eq!(error.raw_os_error(), Some(libc::EILSEQ), "{error}");
            assert!(selected.open_child(&name).is_err());
        }
        Err(error) => panic!("{error}"),
    }
}
