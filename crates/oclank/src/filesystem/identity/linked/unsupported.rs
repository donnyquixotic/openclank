use std::fs;

use super::*;
use crate::fixture::Scratch;

#[test]
fn linked_git_layout_propagates_unsupported_macos_backlink_proof() {
    let fixture = Scratch::created("linked-layout-unsupported-proof");
    let common = fixture.join("main/.git");
    let private = common.join("worktrees/branch");
    let worktree = fixture.join("branch");
    fs::create_dir_all(common.join("objects")).unwrap();
    fs::create_dir_all(&private).unwrap();
    fs::create_dir(&worktree).unwrap();
    fs::write(common.join("HEAD"), b"head").unwrap();
    fs::write(common.join("config"), b"config").unwrap();
    fs::write(private.join("HEAD"), b"private head").unwrap();
    fs::write(private.join("commondir"), b"../..").unwrap();
    fs::write(
        private.join("gitdir"),
        worktree.join(".git").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    fs::write(
        worktree.join(".git"),
        b"gitdir: ../main/.git/worktrees/branch",
    )
    .unwrap();
    let directory = DirectoryIdentity::open(&worktree).unwrap();
    assert!(matches!(
        LinkedGitLayout::open(&directory),
        Err(LinkedError::Backlink(BacklinkError::Identity(
            IdentityError::UnsupportedNativeIdentity
        )))
    ));
}
