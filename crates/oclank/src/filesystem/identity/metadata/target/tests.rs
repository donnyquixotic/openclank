use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;

use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::fixture::Scratch;

#[test]
fn backlink_target_proof_accepts_direct_directory_and_final_aliases_read_only() {
    let fixture = Scratch::created("backlink-aliases");
    let root = fixture.join("worktree");
    fs::create_dir(&root).unwrap();
    fs::write(root.join(".git"), b"gitdir: ../private").unwrap();
    symlink(&root, fixture.join("directory-alias")).unwrap();
    symlink(root.join(".git"), fixture.join("file-alias")).unwrap();
    let parent = DirectoryIdentity::open(&root).unwrap();
    let locator = LocatorFile::open(&parent, LocatorKind::Worktree).unwrap();
    for path in [
        root.join(".git"),
        fixture.join("directory-alias/.git"),
        fixture.join("file-alias"),
    ] {
        let mut selected = BacklinkTarget::open(&locator, &path).unwrap();
        selected.recheck(&locator).unwrap();
        assert!(selected.file.write_all(b"must not write").is_err());
        assert_eq!(fs::read(root.join(".git")).unwrap(), b"gitdir: ../private");
    }
}

#[test]
fn backlink_target_proof_refuses_other_canonical_slots_even_for_the_same_object() {
    let fixture = Scratch::created("backlink-slot");
    fs::write(fixture.join(".git"), b"locator").unwrap();
    fs::hard_link(fixture.join(".git"), fixture.join("hardlink")).unwrap();
    fs::write(fixture.join("other"), b"locator").unwrap();
    let parent = DirectoryIdentity::open(&fixture).unwrap();
    let locator = LocatorFile::open(&parent, LocatorKind::Worktree).unwrap();
    for name in ["hardlink", "other"] {
        assert!(matches!(
            BacklinkTarget::open(&locator, &fixture.join(name)),
            Err(BacklinkError::Changed)
        ));
    }
    assert!(matches!(
        BacklinkTarget::open(&locator, Path::new(".git")),
        Err(BacklinkError::InvalidTarget)
    ));
    fs::write(fixture.join("commondir"), b"..").unwrap();
    let common = LocatorFile::open(&parent, LocatorKind::CommonDirectory).unwrap();
    assert!(matches!(
        BacklinkTarget::open(&common, &fixture.join(".git")),
        Err(BacklinkError::InvalidTarget)
    ));
}

#[test]
fn backlink_target_proof_refuses_retargeting_and_recovers_when_alias_is_restored() {
    let fixture = Scratch::created("backlink-retarget");
    fs::write(fixture.join(".git"), b"locator").unwrap();
    fs::hard_link(fixture.join(".git"), fixture.join("other-slot")).unwrap();
    let alias = fixture.join("alias");
    symlink(fixture.join(".git"), &alias).unwrap();
    let parent = DirectoryIdentity::open(&fixture).unwrap();
    let locator = LocatorFile::open(&parent, LocatorKind::Worktree).unwrap();
    let selected = BacklinkTarget::open(&locator, &alias).unwrap();
    for target in [
        fixture.join("other-slot"),
        fixture.join("missing"),
        fixture.as_ref().to_owned(),
    ] {
        fs::remove_file(&alias).unwrap();
        symlink(target, &alias).unwrap();
        assert!(selected.recheck(&locator).is_err());
        fs::remove_file(&alias).unwrap();
        symlink(fixture.join(".git"), &alias).unwrap();
        selected.recheck(&locator).unwrap();
    }
}

#[test]
fn backlink_target_proof_keeps_the_original_object_even_with_a_fresh_locator() {
    let fixture = Scratch::created("backlink-object");
    let path = fixture.join(".git");
    fs::write(&path, b"same bytes").unwrap();
    let parent = DirectoryIdentity::open(&fixture).unwrap();
    let locator = LocatorFile::open(&parent, LocatorKind::Worktree).unwrap();
    let selected = BacklinkTarget::open(&locator, &path).unwrap();
    fs::rename(&path, fixture.join("old")).unwrap();
    fs::write(&path, b"same bytes").unwrap();
    assert!(selected.recheck(&locator).is_err());
    let fresh = LocatorFile::open(&parent, LocatorKind::Worktree).unwrap();
    assert!(matches!(
        selected.recheck(&fresh),
        Err(BacklinkError::Changed)
    ));
}

#[test]
fn backlink_target_proof_rechecks_the_selected_locators_parent_alias() {
    let fixture = Scratch::created("backlink-parent");
    let root = fixture.join("root");
    fs::create_dir(&root).unwrap();
    fs::write(root.join(".git"), b"locator").unwrap();
    let alias = fixture.join("alias");
    symlink(&root, &alias).unwrap();
    let parent = DirectoryIdentity::open(&alias).unwrap();
    let locator = LocatorFile::open(&parent, LocatorKind::Worktree).unwrap();
    let selected = BacklinkTarget::open(&locator, &root.join(".git")).unwrap();
    fs::remove_file(&alias).unwrap();
    fs::create_dir(&alias).unwrap();
    assert!(selected.recheck(&locator).is_err());
    assert!(BacklinkTarget::open(&locator, &root.join(".git")).is_err());
}

#[test]
fn backlink_target_proof_refuses_fifo_targets_without_waiting_for_a_writer() {
    let fixture = Scratch::created("backlink-fifo");
    fs::write(fixture.join(".git"), b"locator").unwrap();
    let fifo = fixture.join("fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let parent = DirectoryIdentity::open(&fixture).unwrap();
    let locator = LocatorFile::open(&parent, LocatorKind::Worktree).unwrap();
    assert!(BacklinkTarget::open(&locator, &fifo).is_err());
}

#[test]
fn backlink_target_proof_refuses_a_file_swapped_after_native_name_capture() {
    let fixture = Scratch::created("backlink-name-race");
    let path = fixture.join(".git");
    fs::write(&path, b"locator").unwrap();
    let parent = DirectoryIdentity::open(&fixture).unwrap();
    let locator = LocatorFile::open(&parent, LocatorKind::Worktree).unwrap();
    let proof = BacklinkTarget::open(&locator, &path).unwrap();
    let selected = open_target(&path).unwrap();
    let canonical = canonical_name(&selected).unwrap();
    fs::rename(&path, fixture.join("old")).unwrap();
    fs::write(&path, b"locator").unwrap();
    assert!(matches!(
        proof.check_named(&locator, &selected, &canonical),
        Err(BacklinkError::Changed)
    ));
}

#[test]
fn backlink_target_proof_compares_the_locator_object_between_parent_checks() {
    let fixture = Scratch::created("backlink-locator-race");
    let path = fixture.join(".git");
    fs::write(&path, b"locator").unwrap();
    let parent = DirectoryIdentity::open(&fixture).unwrap();
    let locator = LocatorFile::open(&parent, LocatorKind::Worktree).unwrap();
    fs::rename(&path, fixture.join("old")).unwrap();
    fs::write(&path, b"locator").unwrap();
    let selected = open_target(&path).unwrap();
    let canonical = canonical_name(&selected).unwrap();
    let proof = BacklinkTarget {
        file: open_target(&path).unwrap(),
        path,
    };
    assert!(matches!(
        proof.check_named(&locator, &selected, &canonical),
        Err(BacklinkError::Changed)
    ));
}
