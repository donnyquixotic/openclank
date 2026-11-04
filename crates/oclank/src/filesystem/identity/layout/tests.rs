use std::fs;
use std::os::unix::fs::symlink;

use super::*;
use crate::fixture::Scratch;

fn ordinary(root: &Path) -> io::Result<()> {
    fs::create_dir_all(root.join(".git/objects"))?;
    fs::write(root.join(".git/HEAD"), b"not evaluated\xff")?;
    fs::write(root.join(".git/config"), vec![0xff; 16_384])
}

#[test]
fn common_git_layout_retains_exact_roots_without_reading_config_bodies() {
    let fixture = Scratch::created("ordinary-layout");
    ordinary(&fixture).unwrap();
    let root = DirectoryIdentity::open(&fixture).unwrap();
    let selected = CommonGitLayout::open(&root).unwrap();
    assert_eq!(selected.repository().recorded_path(), root.recorded_path());
    assert_eq!(
        OsStr::new(selected.git().recorded_path()),
        Path::new(root.recorded_path()).join(".git").as_os_str()
    );
    selected.recheck().unwrap();
    fs::write(fixture.join(".git/config"), b"changed body, same object").unwrap();
    fs::write(fixture.join(".git/HEAD"), b"changed ref, same object").unwrap();
    selected.recheck().unwrap();
}

#[test]
fn common_git_layout_requires_each_real_marker_without_final_links() {
    for name in [".git", ".git/objects", ".git/HEAD", ".git/config"] {
        let fixture = Scratch::created("ordinary-layout-marker");
        ordinary(&fixture).unwrap();
        let root = DirectoryIdentity::open(&fixture).unwrap();
        let path = fixture.join(name);
        let old = fixture.join("old");
        fs::rename(&path, &old).unwrap();
        assert!(CommonGitLayout::open(&root).is_err(), "missing {name}");
        symlink(&old, &path).unwrap();
        assert!(CommonGitLayout::open(&root).is_err(), "link {name}");
        fs::remove_file(&path).unwrap();
        if old.is_dir() {
            fs::write(&path, b"wrong kind").unwrap();
        } else {
            fs::create_dir(&path).unwrap();
        }
        assert!(CommonGitLayout::open(&root).is_err(), "wrong kind {name}");
    }
}

#[test]
fn common_git_layout_refuses_even_dangling_or_directory_commondir_markers() {
    let fixture = Scratch::created("ordinary-layout-commondir");
    ordinary(&fixture).unwrap();
    let root = DirectoryIdentity::open(&fixture).unwrap();
    let selected = CommonGitLayout::open(&root).unwrap();
    let path = fixture.join(".git/commondir");
    fs::write(&path, b"../elsewhere").unwrap();
    assert!(matches!(selected.recheck(), Err(LayoutError::Unsupported)));
    assert!(matches!(
        CommonGitLayout::open(&root),
        Err(LayoutError::Unsupported)
    ));
    fs::remove_file(&path).unwrap();
    symlink("missing", &path).unwrap();
    assert!(matches!(selected.recheck(), Err(LayoutError::Unsupported)));
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(matches!(selected.recheck(), Err(LayoutError::Unsupported)));
    fs::remove_dir(&path).unwrap();
    selected.recheck().unwrap();
}

#[test]
fn common_git_layout_rechecks_every_held_object_after_same_shape_replacement() {
    for name in [".git", ".git/objects", ".git/HEAD", ".git/config"] {
        let fixture = Scratch::created("ordinary-layout-replaced");
        ordinary(&fixture).unwrap();
        let root = DirectoryIdentity::open(&fixture).unwrap();
        let selected = CommonGitLayout::open(&root).unwrap();
        let path = fixture.join(name);
        let old = fixture.join("old");
        fs::rename(&path, &old).unwrap();
        if name == ".git" {
            ordinary(&fixture).unwrap();
        } else if old.is_dir() {
            fs::create_dir(&path).unwrap();
        } else {
            fs::write(&path, fs::read(&old).unwrap()).unwrap();
        }
        assert!(selected.recheck().is_err(), "{name}");
        CommonGitLayout::open(&root).unwrap();
    }
}

#[test]
fn common_git_layout_rechecks_an_unchanged_layouts_original_parent_alias() {
    let fixture = Scratch::created("ordinary-layout-parent");
    let original = fixture.join("original");
    let other = fixture.join("other");
    ordinary(&original).unwrap();
    ordinary(&other).unwrap();
    let alias = fixture.join("alias");
    symlink(&original, &alias).unwrap();
    let root = DirectoryIdentity::open(&alias).unwrap();
    let selected = CommonGitLayout::open(&root).unwrap();
    fs::remove_file(&alias).unwrap();
    symlink(&other, &alias).unwrap();
    assert!(selected.recheck().is_err());
    assert!(CommonGitLayout::open(&root).is_err());
}

#[test]
fn common_git_layout_requires_the_canonical_direct_git_spelling() {
    let fixture = Scratch::created("ordinary-layout-case");
    ordinary(&fixture).unwrap();
    fs::rename(fixture.join(".git"), fixture.join(".GIT")).unwrap();
    let root = DirectoryIdentity::open(&fixture).unwrap();
    match root.open_child(OsStr::new(".git")) {
        Ok(git) => {
            assert_eq!(
                Path::new(git.recorded_path()).file_name(),
                Some(OsStr::new(".GIT"))
            );
            assert!(matches!(
                CommonGitLayout::open(&root),
                Err(LayoutError::Unsupported)
            ));
        }
        Err(_) => assert!(CommonGitLayout::open(&root).is_err()),
    }
}
