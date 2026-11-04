use std::fs;

use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::fixture::Scratch;

#[test]
fn backlink_target_proof_refuses_macos_vnode_names_before_target_io() {
    let fixture = Scratch::created("backlink-unsupported-native-name");
    let path = fixture.join(".git");
    fs::write(&path, b"locator").unwrap();
    let parent = DirectoryIdentity::open(&fixture).unwrap();
    let locator = LocatorFile::open(&parent, LocatorKind::Worktree).unwrap();
    fs::hard_link(&path, fixture.join("alternate")).unwrap();
    let alternate = open_target(&fixture.join("alternate")).unwrap();
    let _lookup = fs::metadata(&path).unwrap();
    assert!(matches!(
        BacklinkTarget::open(&locator, &fixture.join("alternate")),
        Err(BacklinkError::Identity(
            IdentityError::UnsupportedNativeIdentity
        ))
    ));
    assert!(matches!(
        BacklinkTarget::open(&locator, &fixture.join("missing")),
        Err(BacklinkError::Identity(
            IdentityError::UnsupportedNativeIdentity
        ))
    ));
    let retained = BacklinkTarget {
        file: alternate,
        path,
    };
    assert!(matches!(
        retained.recheck(&locator),
        Err(BacklinkError::Identity(
            IdentityError::UnsupportedNativeIdentity
        ))
    ));
}
