use std::cell::Cell;
use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::outside::OutsideDirectory;
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
use crate::fixture::Scratch;

#[test]
fn private_file_selection_cannot_open_without_a_proved_macos_namespace() {
    let fixture = Scratch::created("private-file-unsupported");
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
    let called = Cell::new(false);
    let result = PrivateDirectory::open(&base, OsStr::new("bindings"), InvocationUser::capture())
        .map_err(PrivateFileError::from)
        .and_then(|parent| {
            PrivateFile::select(&parent, OsStr::new("binding"), |_, _| {
                called.set(true);
                Err(io::Error::other("unexpected open").into())
            })
        });
    assert!(matches!(
        result,
        Err(PrivateFileError::Private(PrivateError::Protection(
            ProtectionError::UnsupportedProtection
        )))
    ));
    assert!(!called.get());
}
