use std::cell::Cell;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::Path;

use super::*;
use crate::filesystem::identity::{DirectoryIdentity, IdentityError};
use crate::fixture::Scratch;

pub(super) fn outside_base(fixture: &Scratch) -> Result<OutsideDirectory, OutsideError> {
    for name in ["repository", "worktree", "data"] {
        fs::create_dir(fixture.join(name)).map_err(IdentityError::from)?;
        symlink(name, fixture.join(format!("{name}-alias"))).map_err(IdentityError::from)?;
    }
    fs::set_permissions(fixture.join("data"), fs::Permissions::from_mode(0o755))
        .map_err(IdentityError::from)?;
    let repository = DirectoryIdentity::open(&fixture.join("repository-alias"))?;
    let worktree = DirectoryIdentity::open(&fixture.join("worktree-alias"))?;
    OutsideDirectory::open_existing(&fixture.join("data-alias"), &repository, &worktree)
}

pub(super) fn private_root(
    base: &OutsideDirectory,
) -> Result<Option<Arc<PrivateDirectory>>, PrivateError> {
    let result = PrivateDirectory::create(base, OsStr::new("bindings"), InvocationUser::capture());
    let opened = base.open_child(OsStr::new("bindings"))?;
    let kind = rustix::fs::fstatfs(&opened.native.directory().0)
        .map_err(io::Error::from)
        .map_err(ProtectionError::from)?
        .f_type;
    match result {
        Err(PrivateError::Protection(ProtectionError::UnsupportedProtection)) if kind != 0xef53 => {
            Ok(None)
        }
        result => result.map(Some),
    }
}

fn private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[test]
fn private_binding_namespaces_allow_private_children_of_a_shared_outside_base() {
    let fixture = Scratch::created("private-namespace-chain");
    let base = outside_base(&fixture).unwrap();
    let Some(root) = private_root(&base).unwrap() else {
        return;
    };
    let child = root.create_private_child(OsStr::new("worktrees")).unwrap();
    child.recheck().unwrap();
    child.sync_ancestors().unwrap();
    let reopened = PrivateDirectory::open(&base, OsStr::new("bindings"), InvocationUser::capture())
        .unwrap()
        .open_child(OsStr::new("worktrees"))
        .unwrap();
    assert_eq!(
        child.outside().canonical_path(),
        reopened.outside().canonical_path()
    );
    assert_eq!(
        fs::metadata(fixture.join("data"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o755
    );
    for path in ["data/bindings", "data/bindings/worktrees"] {
        assert_eq!(
            fs::metadata(fixture.join(path))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o700
        );
    }
}

#[test]
fn private_binding_namespaces_recheck_each_private_ancestor_before_creation() {
    let fixture = Scratch::created("private-namespace-parent-mode");
    let base = outside_base(&fixture).unwrap();
    let Some(root) = private_root(&base).unwrap() else {
        return;
    };
    let child = root.create_private_child(OsStr::new("worktrees")).unwrap();
    let reopened = root.open_child(OsStr::new("worktrees")).unwrap();
    fs::set_permissions(
        root.outside().canonical_path(),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    for selected in [&child, &reopened] {
        assert!(matches!(
            selected.recheck(),
            Err(PrivateError::Protection(ProtectionError::InsecureAccess))
        ));
        assert!(selected.create_private_child(OsStr::new("new")).is_err());
        assert!(!selected.outside().canonical_path().join("new").exists());
        assert_eq!(
            fs::metadata(selected.outside().canonical_path())
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o700
        );
    }
    fs::set_permissions(
        root.outside().canonical_path(),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    child.recheck().unwrap();
    reopened.recheck().unwrap();
}

#[test]
fn private_binding_namespaces_refuse_unsafe_reuse_and_final_links_without_repair() {
    let fixture = Scratch::created("private-namespace-reuse");
    let base = outside_base(&fixture).unwrap();
    let Some(root) = private_root(&base).unwrap() else {
        return;
    };
    let public = root.outside().canonical_path().join("public");
    fs::create_dir(&public).unwrap();
    fs::set_permissions(&public, fs::Permissions::from_mode(0o755)).unwrap();
    for result in [
        root.open_child(OsStr::new("public")),
        root.create_private_child(OsStr::new("public")),
    ] {
        assert!(matches!(
            result,
            Err(PrivateError::Protection(ProtectionError::InsecureAccess))
        ));
    }
    assert_eq!(
        fs::metadata(&public).unwrap().permissions().mode() & 0o7777,
        0o755
    );
    root.create_private_child(OsStr::new("real")).unwrap();
    symlink("real", root.outside().canonical_path().join("link")).unwrap();
    fs::write(root.outside().canonical_path().join("file"), b"unchanged").unwrap();
    for name in ["link", "file"] {
        assert!(root.open_child(OsStr::new(name)).is_err());
    }
    symlink("bindings", fixture.join("data/root-link")).unwrap();
    assert!(matches!(
        PrivateDirectory::open(&base, OsStr::new("root-link"), InvocationUser::capture()),
        Err(PrivateError::Outside(_))
    ));
    assert!(matches!(
        PrivateDirectory::create(&base, OsStr::new("root-link"), InvocationUser::capture()),
        Err(PrivateError::Outside(_))
    ));
}

#[test]
fn private_binding_namespaces_preserve_original_data_repository_and_worktree_aliases() {
    for changed in ["data-alias", "repository-alias", "worktree-alias"] {
        let fixture = Scratch::created("private-namespace-original-alias");
        let base = outside_base(&fixture).unwrap();
        let Some(root) = private_root(&base).unwrap() else {
            return;
        };
        let child = root.create_private_child(OsStr::new("worktrees")).unwrap();
        fs::remove_file(fixture.join(changed)).unwrap();
        fs::create_dir(fixture.join(changed)).unwrap();
        assert!(root.recheck().is_err(), "{changed}");
        assert!(child.recheck().is_err(), "{changed}");
        assert!(child.create_private_child(OsStr::new("new")).is_err());
        assert!(!fixture.join("data/bindings/worktrees/new").exists());
    }
}

#[test]
fn private_binding_namespaces_keep_native_names_through_protection_and_sync() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let fixture = Scratch::created("private-namespace-native-name");
    let base = outside_base(&fixture).unwrap();
    let Some(root) = private_root(&base).unwrap() else {
        return;
    };
    let name = OsString::from_vec(b"worktrees-\xff".to_vec());
    let child = root.create_private_child(&name).unwrap();
    assert_eq!(
        child.outside().canonical_path(),
        root.outside().canonical_path().join(&name)
    );
    child.recheck().unwrap();
    child.sync_ancestors().unwrap();
    assert!(!root.outside().canonical_path().join("worktrees-�").exists());
}

#[test]
fn private_binding_namespaces_guard_sync_before_and_after_with_native_error_precedence() {
    for fail_sync in [false, true] {
        let fixture = Scratch::created("private-namespace-sync");
        let base = outside_base(&fixture).unwrap();
        let Some(root) = private_root(&base).unwrap() else {
            return;
        };
        let child = root.create_private_child(OsStr::new("worktrees")).unwrap();
        let called = Cell::new(false);
        let result = child.sync_with(|outside| {
            called.set(true);
            outside.sync_ancestors()?;
            fs::set_permissions(
                root.outside().canonical_path(),
                fs::Permissions::from_mode(0o755),
            )
            .map_err(IdentityError::from)?;
            if fail_sync {
                Err(IdentityError::Io(io::ErrorKind::PermissionDenied.into()).into())
            } else {
                Ok(())
            }
        });
        assert!(called.get());
        if fail_sync {
            assert!(
                matches!(result, Err(PrivateError::Outside(OutsideError::Identity(IdentityError::Io(error)))) if error.kind() == io::ErrorKind::PermissionDenied)
            );
        } else {
            assert!(matches!(
                result,
                Err(PrivateError::Protection(ProtectionError::InsecureAccess))
            ));
        }
        let called = Cell::new(false);
        assert!(
            child
                .sync_with(|_| {
                    called.set(true);
                    Ok(())
                })
                .is_err()
        );
        assert!(!called.get());
    }
}

#[test]
fn private_binding_namespaces_check_file_protection_and_the_private_chain_together() {
    let fixture = Scratch::created("private-namespace-file");
    let base = outside_base(&fixture).unwrap();
    let Some(root) = private_root(&base).unwrap() else {
        return;
    };
    let child = root.create_private_child(OsStr::new("worktrees")).unwrap();
    let path = child.outside().canonical_path().join("binding");
    let file = private_file(&path).unwrap();
    child.check_file(&file).unwrap();
    fs::hard_link(&path, fixture.join("alias")).unwrap();
    assert!(matches!(
        child.check_file(&file),
        Err(PrivateError::Protection(ProtectionError::MultipleLinks))
    ));
    fs::remove_file(fixture.join("alias")).unwrap();
    child.check_file(&file).unwrap();
    fs::set_permissions(
        root.outside().canonical_path(),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert!(matches!(
        child.check_file(&file),
        Err(PrivateError::Protection(ProtectionError::InsecureAccess))
    ));
}

#[test]
fn private_binding_namespaces_refuse_an_unsupported_actual_namespace_backend() {
    let fixture = Scratch::created("private-namespace-filesystem");
    let base = outside_base(&fixture).unwrap();
    let process =
        OutsideDirectory::open_existing(Path::new("/proc"), &base.repository, &base.worktree)
            .unwrap();
    assert!(matches!(
        PrivateDirectory::open(
            &process,
            OsStr::new(&std::process::id().to_string()),
            InvocationUser::capture()
        ),
        Err(PrivateError::Protection(
            ProtectionError::UnsupportedProtection
        ))
    ));
}

mod frame;
