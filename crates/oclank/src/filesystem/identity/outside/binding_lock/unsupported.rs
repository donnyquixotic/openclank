use std::cell::Cell;
use std::fs;

use super::*;
use crate::filesystem::identity::protection::ProtectionError;
use crate::fixture::Scratch;

#[test]
fn binding_lock_refuses_macos_protection_before_native_lock_acquisition() {
    let fixture = Scratch::created("binding-lock-unsupported");
    for name in ["repository", "worktree", "data"] {
        fs::create_dir(fixture.join(name)).unwrap();
    }
    let repository = DirectoryIdentity::open(&fixture.join("repository")).unwrap();
    let worktree = DirectoryIdentity::open(&fixture.join("worktree")).unwrap();
    let called = Cell::new(false);
    let result = BindingLock::acquire_with(
        &fixture.join("data"),
        &repository,
        &worktree,
        InvocationUser::capture(),
        |_| {
            called.set(true);
            Ok(())
        },
    );
    assert!(matches!(
        result,
        Err(BindingLockError::Directory(PrivateError::Protection(
            ProtectionError::UnsupportedProtection
        )))
    ));
    assert!(!called.get());
    assert!(!fixture.join("data/bindings/lock").exists());
}
