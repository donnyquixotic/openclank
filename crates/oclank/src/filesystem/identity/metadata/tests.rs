use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;

use super::*;
use crate::fixture::Scratch;

#[test]
fn native_metadata_identity_retains_read_only_markers_without_evaluating_bodies() {
    let fixture = Scratch::created("metadata-markers");
    let root = DirectoryIdentity::open(&fixture).unwrap();
    for (kind, name) in [
        (MetadataKind::Head, "HEAD"),
        (MetadataKind::Config, "config"),
    ] {
        fs::write(fixture.join(name), vec![0xff; 16_384]).unwrap();
        let mut held = MetadataFile::open(&root, kind).unwrap();
        held.recheck().unwrap();
        assert!(held.file.write_all(b"must not write").is_err());
        fs::write(fixture.join(name), b"changed in place").unwrap();
        held.recheck().unwrap();
        fs::rename(fixture.join(name), fixture.join("old")).unwrap();
        fs::write(fixture.join(name), b"changed in place").unwrap();
        assert!(matches!(held.recheck(), Err(MetadataError::Changed)));
        fs::remove_file(fixture.join("old")).unwrap();
    }
}

#[test]
fn native_metadata_identity_refuses_links_wrong_kinds_and_missing_files() {
    let fixture = Scratch::created("metadata-kinds");
    let root = DirectoryIdentity::open(&fixture).unwrap();
    for (kind, name) in [
        (LocatorKind::Worktree, ".git"),
        (LocatorKind::CommonDirectory, "commondir"),
        (LocatorKind::Backlink, "gitdir"),
    ] {
        let path = fixture.join(name);
        assert!(LocatorFile::open(&root, kind).is_err());
        fs::create_dir(&path).unwrap();
        assert!(LocatorFile::open(&root, kind).is_err());
        fs::remove_dir(&path).unwrap();
        fs::write(fixture.join("target"), b"locator").unwrap();
        symlink("target", &path).unwrap();
        assert!(LocatorFile::open(&root, kind).is_err());
        fs::remove_file(&path).unwrap();
        symlink("missing", &path).unwrap();
        assert!(LocatorFile::open(&root, kind).is_err());
        fs::remove_file(&path).unwrap();
    }
    for (kind, name) in [
        (MetadataKind::Head, "HEAD"),
        (MetadataKind::Config, "config"),
    ] {
        symlink("target", fixture.join(name)).unwrap();
        assert!(MetadataFile::open(&root, kind).is_err());
    }
}

#[test]
fn native_metadata_identity_bounds_exact_raw_locator_snapshots() {
    let fixture = Scratch::created("metadata-bounds");
    let root = DirectoryIdentity::open(&fixture).unwrap();
    for (kind, name) in [
        (LocatorKind::Worktree, ".git"),
        (LocatorKind::CommonDirectory, "commondir"),
        (LocatorKind::Backlink, "gitdir"),
    ] {
        let path = fixture.join(name);
        for bytes in [
            Vec::new(),
            b"gitdir: ../opaque-\xff\r\n".to_vec(),
            vec![0xff; 8192],
        ] {
            fs::write(&path, &bytes).unwrap();
            let mut held = LocatorFile::open(&root, kind).unwrap();
            assert_eq!(held.bytes(), bytes);
            held.recheck().unwrap();
            held.recheck().unwrap();
        }
        fs::write(&path, vec![0; 8193]).unwrap();
        assert!(matches!(
            LocatorFile::open(&root, kind),
            Err(MetadataError::TooLarge)
        ));
    }
}

#[test]
fn native_metadata_identity_detects_in_place_edits_without_refreshing_original_bytes() {
    let fixture = Scratch::created("metadata-edits");
    let root = DirectoryIdentity::open(&fixture).unwrap();
    let path = fixture.join("commondir");
    for changed in [
        b"modified".to_vec(),
        b"expanded locator".to_vec(),
        b"short".to_vec(),
        Vec::new(),
        vec![b'x'; 8193],
    ] {
        fs::write(&path, b"original").unwrap();
        let mut held = LocatorFile::open(&root, LocatorKind::CommonDirectory).unwrap();
        fs::write(&path, changed).unwrap();
        assert!(held.recheck().is_err());
        assert_eq!(held.bytes(), b"original");
        fs::write(&path, b"original").unwrap();
        held.recheck().unwrap();
    }
}

#[test]
fn native_metadata_identity_refuses_replacement_even_with_equal_bytes() {
    let fixture = Scratch::created("metadata-replaced");
    let root = DirectoryIdentity::open(&fixture).unwrap();
    for (kind, name) in [
        (LocatorKind::Worktree, ".git"),
        (LocatorKind::CommonDirectory, "commondir"),
        (LocatorKind::Backlink, "gitdir"),
    ] {
        let path = fixture.join(name);
        fs::write(&path, b"same bytes").unwrap();
        let mut held = LocatorFile::open(&root, kind).unwrap();
        fs::rename(&path, fixture.join("old")).unwrap();
        fs::write(&path, b"same bytes").unwrap();
        assert!(matches!(held.recheck(), Err(MetadataError::Changed)));
        fs::remove_file(&path).unwrap();
        symlink("old", &path).unwrap();
        assert!(held.recheck().is_err());
        fs::remove_file(&path).unwrap();
        fs::rename(fixture.join("old"), &path).unwrap();
        held.recheck().unwrap();
    }
}

#[test]
fn native_metadata_identity_rechecks_parent_even_for_unchanged_file_objects() {
    let fixture = Scratch::created("metadata-parent");
    let original = fixture.join("original");
    let other = fixture.join("other");
    let alias = fixture.join("alias");
    fs::create_dir(&original).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(original.join("HEAD"), b"head").unwrap();
    fs::write(original.join(".git"), b"locator").unwrap();
    symlink(&original, &alias).unwrap();
    let root = DirectoryIdentity::open(&alias).unwrap();
    let head = MetadataFile::open(&root, MetadataKind::Head).unwrap();
    let mut locator = LocatorFile::open(&root, LocatorKind::Worktree).unwrap();
    fs::remove_file(&alias).unwrap();
    symlink(&other, &alias).unwrap();
    assert!(head.recheck().is_err());
    assert!(locator.recheck().is_err());
    assert!(MetadataFile::open(&root, MetadataKind::Head).is_err());
    assert!(LocatorFile::open(&root, LocatorKind::Worktree).is_err());
    assert_eq!(locator.bytes(), b"locator");
}

#[test]
fn git_locator_grammar_exposes_only_the_original_captured_target() {
    let fixture = Scratch::created("locator-target-snapshot");
    let root = DirectoryIdentity::open(&fixture).unwrap();
    fs::write(fixture.join(".git"), b"gitdir: ../original\r\n").unwrap();
    let mut held = LocatorFile::open(&root, LocatorKind::Worktree).unwrap();
    assert_eq!(held.target().unwrap(), Path::new("../original"));
    fs::write(fixture.join(".git"), b"gitdir: ../replacement\n").unwrap();
    assert!(held.recheck().is_err());
    assert_eq!(held.target().unwrap(), Path::new("../original"));
}
