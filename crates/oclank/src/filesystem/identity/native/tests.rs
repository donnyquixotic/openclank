use std::fs;

use super::*;
use crate::fixture::Scratch;

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_directory_anchor_refuses_a_name_swapped_before_binding_validation() {
    use std::os::unix::fs::symlink;

    for alias_back in [false, true] {
        let fixture = Scratch::created("directory-identity-bind-race");
        let root = fixture.join("root");
        let moved = fixture.join("moved");
        fs::create_dir(&root).unwrap();
        let selection = Selection::Ambient(root.clone());
        let directory = selection.open().unwrap();
        let canonical = canonical_name(&directory).unwrap();
        fs::rename(&root, &moved).unwrap();
        if alias_back {
            symlink(&moved, &root).unwrap();
        } else {
            fs::create_dir(&root).unwrap();
        }
        assert!(matches!(
            NativeDirectory::bind_named(selection, directory, canonical),
            Err(IdentityError::Changed)
        ));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_directory_anchor_refuses_a_name_swapped_during_recheck() {
    use std::os::unix::fs::symlink;

    for alias_back in [false, true] {
        let fixture = Scratch::created("directory-identity-check-race");
        let root = fixture.join("root");
        let moved = fixture.join("moved");
        fs::create_dir(&root).unwrap();
        let held = NativeDirectory::open(&root).unwrap();
        let selected = held.selection.open().unwrap();
        let canonical = canonical_name(&selected).unwrap();
        fs::rename(&root, &moved).unwrap();
        if alias_back {
            symlink(&moved, &root).unwrap();
        } else {
            fs::create_dir(&root).unwrap();
        }
        assert!(matches!(
            held.recheck_named(&selected, &canonical),
            Err(IdentityError::Changed)
        ));
    }
}

#[test]
fn native_directory_anchor_preserves_non_unicode_root_names_without_substitution() {
    use std::os::unix::ffi::OsStringExt;

    let fixture = Scratch::created("native-anchor-byte-root");
    let name = OsString::from_vec(b"root-\xff".to_vec());
    fs::create_dir(fixture.join("root-�")).unwrap();
    let path = fixture.join(&name);
    match fs::create_dir(&path) {
        Ok(()) => {
            let selected = NativeDirectory::open(&path).unwrap();
            assert_eq!(
                selected.canonical_path().file_name(),
                Some(name.as_os_str())
            );
            selected.recheck().unwrap();
            selected.sync_all().unwrap();
            assert!(matches!(
                super::super::DirectoryIdentity::open(&path),
                Err(IdentityError::Unrepresentable)
            ));
        }
        Err(error) => {
            assert_eq!(error.raw_os_error(), Some(libc::EILSEQ), "{error}");
            assert!(NativeDirectory::open(&path).is_err());
        }
    }
}

#[test]
fn native_directory_anchor_preserves_opaque_child_names_and_refuses_final_links() {
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::symlink;

    let fixture = Scratch::created("native-anchor-byte-child");
    let selected = NativeDirectory::open(&fixture).unwrap();
    let name = OsString::from_vec(b"child-\xff".to_vec());
    fs::create_dir(fixture.join("child-�")).unwrap();
    match fs::create_dir(fixture.join(&name)) {
        Ok(()) => {
            let child = selected.open_child(&name).unwrap();
            assert_eq!(child.canonical_path().file_name(), Some(name.as_os_str()));
            child.recheck().unwrap();
            symlink(&name, fixture.join("alias")).unwrap();
            assert!(selected.open_child(OsStr::new("alias")).is_err());
        }
        Err(error) => {
            assert_eq!(error.raw_os_error(), Some(libc::EILSEQ), "{error}");
            assert!(selected.open_child(&name).is_err());
        }
    }
}

#[test]
fn native_directory_anchor_keeps_record_restrictions_in_the_representable_wrapper() {
    let fixture = Scratch::created("native-anchor-record-boundary");
    let path = fixture.join("line\nbreak");
    fs::create_dir(&path).unwrap();
    let native = NativeDirectory::open(&path).unwrap();
    assert_eq!(
        native.canonical_path().file_name(),
        Some(OsStr::new("line\nbreak"))
    );
    native.recheck().unwrap();
    assert!(matches!(
        super::super::DirectoryIdentity::open(&path),
        Err(IdentityError::Unrepresentable)
    ));
}

#[test]
fn checked_directory_sync_synchronizes_existing_and_created_native_objects() {
    let fixture = Scratch::created("checked-directory-sync");
    let native = NativeDirectory::open(&fixture).unwrap();
    fs::write(
        fixture.join("entry"),
        b"file contents are synchronized separately",
    )
    .unwrap();
    native.sync_all().unwrap();
    fs::create_dir(fixture.join("child")).unwrap();
    native
        .open_child(OsStr::new("child"))
        .unwrap()
        .sync_all()
        .unwrap();
}

#[test]
fn checked_directory_sync_refuses_stale_aliases_before_sync_io() {
    use std::cell::Cell;
    use std::os::unix::fs::symlink;

    let fixture = Scratch::created("checked-directory-before-sync");
    fs::create_dir(fixture.join("original")).unwrap();
    fs::create_dir(fixture.join("other")).unwrap();
    let alias = fixture.join("alias");
    symlink("original", &alias).unwrap();
    let native = NativeDirectory::open(&alias).unwrap();
    fs::remove_file(&alias).unwrap();
    symlink("other", &alias).unwrap();
    let attempted = Cell::new(false);
    assert!(
        native
            .sync_with(|_| {
                attempted.set(true);
                Ok(())
            })
            .is_err()
    );
    assert!(!attempted.get());
}

#[test]
fn checked_directory_sync_rechecks_after_io_and_preserves_native_sync_errors() {
    use std::os::unix::fs::symlink;

    for fail_sync in [false, true] {
        let fixture = Scratch::created("checked-directory-after-sync");
        fs::create_dir(fixture.join("original")).unwrap();
        fs::create_dir(fixture.join("other")).unwrap();
        let alias = fixture.join("alias");
        symlink("original", &alias).unwrap();
        let native = NativeDirectory::open(&alias).unwrap();
        let result = native.sync_with(|_| {
            fs::remove_file(&alias)?;
            symlink("other", &alias)?;
            if fail_sync {
                Err(IdentityError::Io(io::ErrorKind::PermissionDenied.into()))
            } else {
                Ok(())
            }
        });
        if fail_sync {
            assert!(
                matches!(result, Err(IdentityError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied)
            );
        } else {
            assert!(matches!(result, Err(IdentityError::Changed)));
        }
    }
}

#[test]
fn checked_directory_sync_refuses_a_different_object_even_when_it_is_a_directory() {
    let fixture = Scratch::created("checked-directory-object");
    fs::create_dir(fixture.join("first")).unwrap();
    fs::create_dir(fixture.join("second")).unwrap();
    let first = NativeDirectory::open(&fixture.join("first")).unwrap();
    let second = NativeDirectory::open(&fixture.join("second")).unwrap();
    let different = second.directory().0.open(".").unwrap();
    assert!(matches!(
        sync_directory_file(first.directory(), &different),
        Err(IdentityError::Changed)
    ));
    fs::write(fixture.join("file"), b"not a directory").unwrap();
    let file = NativeDirectory::open(&fixture)
        .unwrap()
        .directory()
        .0
        .open("file")
        .unwrap();
    assert!(matches!(
        sync_directory_file(first.directory(), &file),
        Err(IdentityError::Changed)
    ));
}

#[test]
fn native_parent_anchors_keep_the_parent_used_to_select_a_real_child() {
    use std::os::unix::fs::symlink;

    let fixture = Scratch::created("native-parent-child-selection");
    fs::create_dir_all(fixture.join("original/child")).unwrap();
    fs::create_dir(fixture.join("other")).unwrap();
    let alias = fixture.join("alias");
    symlink("original", &alias).unwrap();
    let original = NativeDirectory::open(&alias).unwrap();
    let child = original.open_child(OsStr::new("child")).unwrap();
    let parent = child.parent().unwrap().unwrap();
    assert!(Arc::ptr_eq(&parent, &original));
    parent.sync_all().unwrap();
    fs::remove_file(&alias).unwrap();
    symlink("other", &alias).unwrap();
    assert!(parent.recheck().is_err());
    assert!(child.parent().is_err());
}

#[test]
fn native_parent_anchors_bind_the_original_alias_of_an_ambient_child() {
    use std::os::unix::fs::symlink;

    let fixture = Scratch::created("native-parent-ambient-selection");
    for name in ["original", "other"] {
        fs::create_dir(fixture.join(name)).unwrap();
    }
    let alias = fixture.join("alias");
    symlink("original", &alias).unwrap();
    let child = NativeDirectory::open(&alias).unwrap();
    let parent = child.parent().unwrap().unwrap();
    assert_eq!(
        parent.canonical_path(),
        child.canonical_path().parent().unwrap()
    );
    fs::remove_file(&alias).unwrap();
    symlink("other", &alias).unwrap();
    assert!(parent.recheck().is_err());
}

#[test]
fn native_parent_anchors_refuse_a_child_moved_after_parent_lookup() {
    let fixture = Scratch::created("native-parent-lookup-race");
    fs::create_dir(fixture.join("child")).unwrap();
    fs::create_dir(fixture.join("other")).unwrap();
    let child = NativeDirectory::open(&fixture.join("child")).unwrap();
    let selection = Selection::Parent {
        child: Arc::clone(&child),
    };
    let directory = selection.open().unwrap();
    let canonical = canonical_name(&directory).unwrap();
    fs::rename(fixture.join("child"), fixture.join("other/moved")).unwrap();
    assert!(NativeDirectory::bind_named(selection, directory, canonical).is_err());
}

#[test]
fn native_parent_anchors_preserve_opaque_names_and_stop_at_filesystem_root() {
    use std::os::unix::ffi::OsStringExt;

    let fixture = Scratch::created("native-parent-byte-name");
    let name = OsString::from_vec(b"child-\xff".to_vec());
    fs::create_dir(fixture.join("child-�")).unwrap();
    match fs::create_dir(fixture.join(&name)) {
        Ok(()) => {
            let child = NativeDirectory::open(&fixture.join(&name)).unwrap();
            let parent = child.parent().unwrap().unwrap();
            assert_eq!(
                parent.canonical_path(),
                child.canonical_path().parent().unwrap()
            );
            parent.sync_all().unwrap();
        }
        Err(error) => {
            assert_eq!(error.raw_os_error(), Some(libc::EILSEQ), "{error}");
            assert!(NativeDirectory::open(&fixture.join(&name)).is_err());
        }
    }
    assert!(
        NativeDirectory::open(Path::new("/"))
            .unwrap()
            .parent()
            .unwrap()
            .is_none()
    );
}

#[test]
fn native_parent_anchors_keep_intermediate_relationships_during_nested_traversal() {
    let fixture = Scratch::created("native-parent-nested");
    fs::create_dir_all(fixture.join("first/second/third")).unwrap();
    let child = NativeDirectory::open(&fixture.join("first/second/third")).unwrap();
    let parent = child.parent().unwrap().unwrap();
    let grandparent = parent.parent().unwrap().unwrap();
    grandparent.recheck().unwrap();
    fs::rename(
        fixture.join("first/second/third"),
        fixture.join("first/second/moved"),
    )
    .unwrap();
    assert!(parent.recheck().is_err());
    assert!(grandparent.recheck().is_err());
}

#[test]
fn native_parent_anchors_lookup_the_parent_of_the_held_child_after_name_replacement() {
    let fixture = Scratch::created("native-parent-held-lookup");
    fs::create_dir_all(fixture.join("original/child")).unwrap();
    let original = NativeDirectory::open(&fixture.join("original")).unwrap();
    let child = NativeDirectory::open(&fixture.join("original/child")).unwrap();
    fs::rename(fixture.join("original"), fixture.join("moved")).unwrap();
    fs::create_dir_all(fixture.join("original/child")).unwrap();
    let selected = Selection::Parent { child }.open().unwrap();
    assert!(same_directory(&selected, original.directory()).unwrap());
}

#[cfg(target_os = "linux")]
#[test]
fn checked_directory_sync_propagates_an_actual_path_only_descriptor_sync_failure() {
    let fixture = Scratch::created("checked-directory-path-only-sync");
    let native = NativeDirectory::open(&fixture).unwrap();
    let path_only =
        cap_std::fs::File::from_std(native.directory().0.try_clone().unwrap().into_std_file());
    assert!(matches!(
        sync_directory_file(native.directory(), &path_only),
        Err(IdentityError::Io(error)) if error.raw_os_error() == Some(libc::EBADF)
    ));
}

#[test]
fn native_graph_alias_failures_preserve_original_duplicate_root_positions() {
    use std::cell::Cell;
    use std::os::unix::fs::symlink;

    for closing in [false, true] {
        let fixture = Scratch::created("native-portable-attribution");
        fs::create_dir(fixture.join("tree")).unwrap();
        symlink("tree", fixture.join("a")).unwrap();
        symlink("tree", fixture.join("b")).unwrap();
        let a = NativeDirectory::open(&fixture.join("a")).unwrap();
        let b = NativeDirectory::open(&fixture.join("b")).unwrap();
        if !closing {
            fs::remove_file(fixture.join("b")).unwrap();
        }
        let called = Cell::new(false);
        let error = graph::verify_roots_attributed_controlled(
            [a.as_ref(), a.as_ref(), b.as_ref()],
            VerificationControl::unbounded(),
            |checked| {
                called.set(true);
                checked.require(&a)?;
                checked.require(&b)?;
                fs::remove_file(fixture.join("b")).unwrap();
                Ok::<_, IdentityError>(())
            },
        )
        .unwrap_err();
        assert!(
            matches!(error, graph::GraphFailure::Directory {root: 2, error: IdentityError::Io(error)} if error.kind() == io::ErrorKind::NotFound)
        );
        assert_eq!(called.get(), closing);
    }
}
