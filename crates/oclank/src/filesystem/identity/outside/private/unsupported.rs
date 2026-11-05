use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::fixture::Scratch;

#[test]
fn private_binding_namespaces_refuse_unavailable_macos_enforcement_and_acl_proof() {
    let fixture = Scratch::created("private-namespace-unsupported");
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
    assert!(matches!(
        PrivateDirectory::open(&base, OsStr::new("bindings"), InvocationUser::capture()),
        Err(PrivateError::Protection(
            ProtectionError::UnsupportedProtection
        ))
    ));
    assert!(matches!(
        PrivateDirectory::create(&base, OsStr::new("bindings"), InvocationUser::capture()),
        Err(PrivateError::Protection(
            ProtectionError::UnsupportedProtection
        ))
    ));
}
