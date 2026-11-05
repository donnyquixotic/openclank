use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::outside::OutsideDirectory;
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
use crate::fixture::Scratch;

#[test]
fn protected_binding_snapshot_refuses_unavailable_macos_protection_before_contents() {
    let fixture = Scratch::created("protected-snapshot-unsupported");
    for name in ["repository", "worktree", "data", "data/bindings"] {
        fs::create_dir(fixture.join(name)).unwrap();
    }
    fs::set_permissions(
        fixture.join("data/bindings"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let repository = DirectoryIdentity::open(&fixture.join("repository")).unwrap();
    let worktree = DirectoryIdentity::open(&fixture.join("worktree")).unwrap();
    let base =
        OutsideDirectory::open_existing(&fixture.join("data"), &repository, &worktree).unwrap();
    let result = PrivateDirectory::open(&base, OsStr::new("bindings"), InvocationUser::capture())
        .map_err(ProtectedSnapshotError::from)
        .and_then(|parent| ProtectedBindingSnapshot::open(&parent, OsStr::new("binding")));
    assert!(matches!(
        result,
        Err(ProtectedSnapshotError::Directory(PrivateError::Protection(
            ProtectionError::UnsupportedProtection
        )))
    ));
}
