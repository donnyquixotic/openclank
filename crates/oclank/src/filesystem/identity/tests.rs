use std::fs;

use super::*;
use crate::fixture::Scratch;

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_directory_identity_keeps_exact_canonical_alias_binding() {
    use std::os::unix::fs::symlink;

    let fixture = Scratch::created("directory-identity-alias");
    let root = fixture.join("root");
    let alias = fixture.join("alias");
    fs::create_dir(&root).unwrap();
    symlink(&root, &alias).unwrap();
    let held = DirectoryIdentity::open(&alias).unwrap();
    let direct = DirectoryIdentity::open(&root).unwrap();
    assert_eq!(held.recorded_path(), direct.recorded_path());
    assert!(Path::new(held.recorded_path()).is_absolute());
    held.recheck().unwrap();
    fs::remove_file(&alias).unwrap();
    fs::create_dir(&alias).unwrap();
    assert!(matches!(held.recheck(), Err(IdentityError::Changed)));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_directory_identity_rejects_replacement_and_same_object_alias_substitution() {
    use std::os::unix::fs::symlink;

    for alias_back in [false, true] {
        let fixture = Scratch::created("directory-identity-replaced");
        let root = fixture.join("root");
        let moved = fixture.join("moved");
        fs::create_dir(&root).unwrap();
        let held = DirectoryIdentity::open(&root).unwrap();
        fs::rename(&root, &moved).unwrap();
        if alias_back {
            symlink(&moved, &root).unwrap();
        } else {
            fs::create_dir(&root).unwrap();
        }
        assert!(matches!(held.recheck(), Err(IdentityError::Changed)));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_directory_identity_children_refuse_links_and_non_components() {
    use std::os::unix::fs::symlink;

    let fixture = Scratch::created("directory-identity-child");
    fs::create_dir(fixture.join("child")).unwrap();
    fs::write(fixture.join("file"), "text").unwrap();
    symlink("child", fixture.join("link")).unwrap();
    symlink("missing", fixture.join("dangling")).unwrap();
    let held = DirectoryIdentity::open(&fixture).unwrap();
    let child = held.open_child(OsStr::new("child")).unwrap();
    child.recheck().unwrap();
    for name in ["", ".", "..", "child/", "child/nested", "/absolute"] {
        assert!(
            matches!(
                held.open_child(OsStr::new(name)),
                Err(IdentityError::InvalidName)
            ),
            "{name}"
        );
    }
    for name in ["file", "link", "dangling", "missing"] {
        assert!(held.open_child(OsStr::new(name)).is_err(), "{name}");
    }
    fs::rename(fixture.join("child"), fixture.join("moved")).unwrap();
    symlink("moved", fixture.join("child")).unwrap();
    assert!(child.recheck().is_err());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_directory_identity_rechecks_parent_even_when_child_object_is_unchanged() {
    use std::os::unix::fs::symlink;

    let fixture = Scratch::created("directory-identity-parent");
    let root = fixture.join("root");
    let other = fixture.join("other");
    let alias = fixture.join("alias");
    fs::create_dir_all(root.join("child")).unwrap();
    fs::create_dir(&other).unwrap();
    symlink(&root, &alias).unwrap();
    let parent = DirectoryIdentity::open(&alias).unwrap();
    let child = parent.open_child(OsStr::new("child")).unwrap();
    fs::remove_file(&alias).unwrap();
    symlink(&other, &alias).unwrap();
    assert!(matches!(child.recheck(), Err(IdentityError::Changed)));
    assert!(matches!(
        parent.open_child(OsStr::new("child")),
        Err(IdentityError::Changed)
    ));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_directory_identity_refuses_unrepresentable_canonical_names() {
    let fixture = Scratch::created("directory-identity-text");
    let path = fixture.join("line\nbreak");
    fs::create_dir(&path).unwrap();
    assert!(matches!(
        DirectoryIdentity::open(&path),
        Err(IdentityError::Unrepresentable)
    ));
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[test]
fn native_directory_identity_refuses_unproved_comparison_before_admission() {
    let fixture = Scratch::created("directory-identity-unsupported");
    let root = fixture.join("root");
    fs::create_dir(&root).unwrap();
    assert!(matches!(
        DirectoryIdentity::open(&root),
        Err(IdentityError::UnsupportedNativeIdentity)
    ));
    fs::rename(&root, fixture.join("moved")).unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_directory_identity_records_one_name_for_case_aliases() {
    let fixture = Scratch::created("directory-identity-case");
    let root = fixture.join("Mixed-Case");
    let alias = fixture.join("mixed-case");
    fs::create_dir(&root).unwrap();
    let held = DirectoryIdentity::open(&root).unwrap();
    if alias.exists() {
        let other = DirectoryIdentity::open(&alias).unwrap();
        assert_eq!(held.recorded_path(), other.recorded_path());
    } else {
        assert!(DirectoryIdentity::open(&alias).is_err());
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_directory_identity_refuses_non_unicode_root_without_substitution() {
    use std::os::unix::ffi::OsStringExt;

    let fixture = Scratch::created("directory-identity-native-name");
    let raw = OsString::from_vec(b"directory-\xff".to_vec());
    fs::create_dir(fixture.join("directory-�")).unwrap();
    let path = fixture.join(raw);
    match fs::create_dir(&path) {
        Ok(()) => assert!(matches!(
            DirectoryIdentity::open(&path),
            Err(IdentityError::Unrepresentable)
        )),
        Err(error) => {
            assert_eq!(error.raw_os_error(), Some(libc::EILSEQ), "{error}");
            assert!(DirectoryIdentity::open(&path).is_err());
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_directory_identity_refuses_a_name_swapped_before_binding_validation() {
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
            DirectoryIdentity::bind_named(selection, directory, canonical),
            Err(IdentityError::Changed)
        ));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_directory_identity_refuses_a_name_swapped_during_recheck() {
    use std::os::unix::fs::symlink;

    for alias_back in [false, true] {
        let fixture = Scratch::created("directory-identity-check-race");
        let root = fixture.join("root");
        let moved = fixture.join("moved");
        fs::create_dir(&root).unwrap();
        let held = DirectoryIdentity::open(&root).unwrap();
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
