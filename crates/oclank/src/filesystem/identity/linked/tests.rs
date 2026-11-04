use std::fs;
use std::io;
use std::os::unix::fs::symlink;

use super::*;
use crate::fixture::Scratch;

fn linked(root: &Path, name: &str) -> io::Result<()> {
    let common = root.join("main/.git");
    let private = common.join("worktrees").join(name);
    let worktree = root.join(name);
    fs::create_dir_all(common.join("objects"))?;
    fs::create_dir_all(&private)?;
    fs::create_dir_all(&worktree)?;
    fs::write(common.join("HEAD"), b"not evaluated")?;
    fs::write(common.join("config"), vec![0xff; 16_384])?;
    fs::write(private.join("HEAD"), b"private ref")?;
    fs::write(private.join("commondir"), b"../..\r\n")?;
    fs::write(
        private.join("gitdir"),
        worktree.join(".git").as_os_str().as_encoded_bytes(),
    )?;
    fs::write(
        worktree.join(".git"),
        format!("gitdir: ../main/.git/worktrees/{name}\n"),
    )
}

#[test]
fn linked_git_layout_selects_two_worktrees_with_one_common_repository() {
    let fixture = Scratch::created("linked-layout-roots");
    linked(&fixture, "alpha").unwrap();
    linked(&fixture, "beta").unwrap();
    let alpha = DirectoryIdentity::open(&fixture.join("alpha")).unwrap();
    let beta = DirectoryIdentity::open(&fixture.join("beta")).unwrap();
    let mut first = LinkedGitLayout::open(&alpha).unwrap();
    let mut second = LinkedGitLayout::open(&beta).unwrap();
    assert_eq!(first.worktree().recorded_path(), alpha.recorded_path());
    assert_eq!(second.worktree().recorded_path(), beta.recorded_path());
    assert_ne!(
        first.worktree().recorded_path(),
        second.worktree().recorded_path()
    );
    assert_eq!(
        first.repository().recorded_path(),
        second.repository().recorded_path()
    );
    assert_eq!(
        first.common().recorded_path(),
        second.common().recorded_path()
    );
    assert_ne!(first.git().recorded_path(), second.git().recorded_path());
    first.recheck().unwrap();
    second.recheck().unwrap();
}

#[test]
fn linked_git_layout_accepts_canonical_directory_and_backlink_target_aliases() {
    let fixture = Scratch::created("linked-layout-aliases");
    linked(&fixture, "branch").unwrap();
    let private = fixture.join("main/.git/worktrees/branch");
    symlink(&private, fixture.join("private-alias")).unwrap();
    symlink(fixture.join("main/.git"), fixture.join("common-alias")).unwrap();
    symlink(fixture.join("branch/.git"), fixture.join("backlink-alias")).unwrap();
    fs::write(fixture.join("branch/.git"), b"gitdir: ../private-alias").unwrap();
    fs::write(
        private.join("commondir"),
        fixture.join("common-alias").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    fs::write(
        private.join("gitdir"),
        fixture
            .join("backlink-alias")
            .as_os_str()
            .as_encoded_bytes(),
    )
    .unwrap();
    let worktree = DirectoryIdentity::open(&fixture.join("branch")).unwrap();
    let mut selected = LinkedGitLayout::open(&worktree).unwrap();
    selected.recheck().unwrap();
    fs::hard_link(fixture.join("branch/.git"), fixture.join("other-slot")).unwrap();
    for (name, replacement, original) in [
        ("private-alias", fixture.join("main/.git"), private.clone()),
        ("common-alias", private, fixture.join("main/.git")),
        (
            "backlink-alias",
            fixture.join("other-slot"),
            fixture.join("branch/.git"),
        ),
    ] {
        let alias = fixture.join(name);
        fs::remove_file(&alias).unwrap();
        symlink(replacement, &alias).unwrap();
        assert!(selected.recheck().is_err(), "{name}");
        fs::remove_file(&alias).unwrap();
        symlink(original, &alias).unwrap();
        selected.recheck().unwrap();
    }
}

#[test]
fn linked_git_layout_refuses_missing_wrong_kind_and_symlink_private_metadata() {
    for name in [
        "branch/.git",
        "main/.git/worktrees/branch/HEAD",
        "main/.git/worktrees/branch/commondir",
        "main/.git/worktrees/branch/gitdir",
    ] {
        let fixture = Scratch::created("linked-layout-markers");
        linked(&fixture, "branch").unwrap();
        let worktree = DirectoryIdentity::open(&fixture.join("branch")).unwrap();
        let path = fixture.join(name);
        let old = fixture.join("old");
        fs::rename(&path, &old).unwrap();
        assert!(LinkedGitLayout::open(&worktree).is_err(), "missing {name}");
        symlink(&old, &path).unwrap();
        assert!(LinkedGitLayout::open(&worktree).is_err(), "symlink {name}");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(
            LinkedGitLayout::open(&worktree).is_err(),
            "directory {name}"
        );
    }
}

#[test]
fn linked_git_layout_requires_a_real_direct_private_child_of_common_worktrees() {
    let fixture = Scratch::created("linked-layout-private-slot");
    linked(&fixture, "branch").unwrap();
    let private = fixture.join("main/.git/worktrees/branch");
    let moved = fixture.join("outside");
    fs::rename(&private, &moved).unwrap();
    fs::write(fixture.join("branch/.git"), b"gitdir: ../outside").unwrap();
    fs::write(moved.join("commondir"), b"../main/.git").unwrap();
    let worktree = DirectoryIdentity::open(&fixture.join("branch")).unwrap();
    assert!(matches!(
        LinkedGitLayout::open(&worktree),
        Err(LinkedError::Unsupported)
    ));
    symlink(&moved, &private).unwrap();
    fs::write(
        fixture.join("branch/.git"),
        b"gitdir: ../main/.git/worktrees/branch",
    )
    .unwrap();
    assert!(matches!(
        LinkedGitLayout::open(&worktree),
        Err(LinkedError::Unsupported)
    ));
}

#[test]
fn linked_git_layout_rechecks_every_original_locator_body() {
    for name in [
        "branch/.git",
        "main/.git/worktrees/branch/commondir",
        "main/.git/worktrees/branch/gitdir",
    ] {
        let fixture = Scratch::created("linked-layout-body");
        linked(&fixture, "branch").unwrap();
        let worktree = DirectoryIdentity::open(&fixture.join("branch")).unwrap();
        let mut selected = LinkedGitLayout::open(&worktree).unwrap();
        let path = fixture.join(name);
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"changed in place").unwrap();
        assert!(selected.recheck().is_err(), "{name}");
        fs::write(&path, original).unwrap();
        selected.recheck().unwrap();
    }
}

#[test]
fn linked_git_layout_refuses_replacement_of_selected_native_objects() {
    for name in [
        "branch/.git",
        "main/.git/worktrees/branch/HEAD",
        "main/.git/worktrees/branch/commondir",
        "main/.git/worktrees/branch/gitdir",
        "main/.git/config",
    ] {
        let fixture = Scratch::created("linked-layout-object");
        linked(&fixture, "branch").unwrap();
        let worktree = DirectoryIdentity::open(&fixture.join("branch")).unwrap();
        let mut selected = LinkedGitLayout::open(&worktree).unwrap();
        let path = fixture.join(name);
        let original = fs::read(&path).unwrap();
        fs::rename(&path, fixture.join("old")).unwrap();
        fs::write(&path, original).unwrap();
        assert!(selected.recheck().is_err(), "{name}");
    }
}

#[test]
fn linked_git_layout_requires_the_original_locator_slot_backlink() {
    let fixture = Scratch::created("linked-layout-backlink");
    linked(&fixture, "branch").unwrap();
    let worktree = DirectoryIdentity::open(&fixture.join("branch")).unwrap();
    let backlink = fixture.join("main/.git/worktrees/branch/gitdir");
    fs::hard_link(fixture.join("branch/.git"), fixture.join("other-slot")).unwrap();
    fs::write(
        &backlink,
        fixture.join("other-slot").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    assert!(matches!(
        LinkedGitLayout::open(&worktree),
        Err(LinkedError::Backlink(BacklinkError::Changed))
    ));
    fs::write(&backlink, b"../relative").unwrap();
    assert!(matches!(
        LinkedGitLayout::open(&worktree),
        Err(LinkedError::Locator(LocatorError::RelativeBacklink))
    ));
}

#[test]
fn linked_git_layout_compares_simultaneously_held_same_name_objects() {
    let fixture = Scratch::created("linked-layout-held-comparison");
    let path = fixture.join("directory");
    fs::create_dir(&path).unwrap();
    let original = DirectoryIdentity::open(&path).unwrap();
    fs::rename(&path, fixture.join("old")).unwrap();
    fs::create_dir(&path).unwrap();
    let current = DirectoryIdentity::open(&path).unwrap();
    assert_eq!(original.recorded_path(), current.recorded_path());
    assert!(matches!(
        require_same(&original, &current),
        Err(LinkedError::Unsupported)
    ));
}
