use std::fs::{self, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::Path;

use super::*;
use crate::filesystem::identity::protection::InvocationUser;
use crate::fixture::Scratch;

fn private_file(fixture: &Scratch) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(fixture.join("binding"))
}

#[test]
fn native_binding_protection_accepts_private_held_files_and_directories() {
    let fixture = Scratch::created("protection-private");
    let user = InvocationUser::capture();
    let file = private_file(&fixture).unwrap();
    assert_eq!(user.uid, file.metadata().unwrap().uid());
    if rustix::fs::fstatfs(&file).unwrap().f_type != EXT_FAMILY {
        assert!(matches!(
            user.check_file(&file),
            Err(ProtectionError::UnsupportedProtection)
        ));
        return;
    }
    for mode in [0o400, 0o600] {
        file.set_permissions(fs::Permissions::from_mode(mode))
            .unwrap();
        user.check_file(&file).unwrap();
    }
    fs::create_dir(fixture.join("directory")).unwrap();
    fs::create_dir(fixture.join("directory/child")).unwrap();
    let directory = NativeDirectory::open(&fixture.join("directory")).unwrap();
    assert!(directory.directory().0.dir_metadata().unwrap().nlink() > 1);
    for mode in [0o500, 0o700] {
        fs::set_permissions(fixture.join("directory"), fs::Permissions::from_mode(mode)).unwrap();
        user.check_directory(&directory).unwrap();
    }
}

#[test]
fn native_binding_protection_refuses_all_non_single_file_link_counts() {
    let fixture = Scratch::created("protection-hardlinks");
    let user = InvocationUser::capture();
    let file = private_file(&fixture).unwrap();
    if rustix::fs::fstatfs(&file).unwrap().f_type != EXT_FAMILY {
        assert!(matches!(
            user.check_file(&file),
            Err(ProtectionError::UnsupportedProtection)
        ));
        return;
    }
    for name in ["repository", "worktree", "outside"] {
        fs::create_dir(fixture.join(name)).unwrap();
        let alias = fixture.join(name).join("alias");
        fs::hard_link(fixture.join("binding"), &alias).unwrap();
        assert!(matches!(
            user.check_file(&file),
            Err(ProtectionError::MultipleLinks)
        ));
        fs::remove_file(&alias).unwrap();
        user.check_file(&file).unwrap();
    }
    fs::remove_file(fixture.join("binding")).unwrap();
    assert_eq!(file.metadata().unwrap().nlink(), 0);
    assert!(matches!(
        user.check_file(&file),
        Err(ProtectionError::MultipleLinks)
    ));
}

#[test]
fn native_binding_protection_compares_the_captured_user_with_actual_ownership() {
    let fixture = Scratch::created("protection-owner");
    let file = private_file(&fixture).unwrap();
    let user = InvocationUser {
        uid: file.metadata().unwrap().uid().checked_add(1).unwrap(),
    };
    if rustix::fs::fstatfs(&file).unwrap().f_type != EXT_FAMILY {
        assert!(matches!(
            user.check_file(&file),
            Err(ProtectionError::UnsupportedProtection)
        ));
        return;
    }
    assert!(matches!(
        user.check_file(&file),
        Err(ProtectionError::WrongOwner)
    ));
    fs::create_dir(fixture.join("directory")).unwrap();
    fs::set_permissions(fixture.join("directory"), fs::Permissions::from_mode(0o700)).unwrap();
    let directory = NativeDirectory::open(&fixture.join("directory")).unwrap();
    assert!(matches!(
        user.check_directory(&directory),
        Err(ProtectionError::WrongOwner)
    ));
}

#[test]
fn native_binding_protection_rejects_every_forbidden_mode_and_special_bit() {
    for mode in 0..=0o7777 {
        let file = require_access(1000, 1000, mode, Kind::File);
        assert_eq!(file.is_ok(), matches!(mode, 0o400 | 0o600), "file {mode:o}");
        if !matches!(mode, 0o400 | 0o600) {
            assert!(matches!(file, Err(ProtectionError::InsecureAccess)));
        }
        let directory = require_access(1000, 1000, mode, Kind::Directory);
        assert_eq!(
            directory.is_ok(),
            matches!(mode, 0o500 | 0o700),
            "directory {mode:o}"
        );
        if !matches!(mode, 0o500 | 0o700) {
            assert!(matches!(directory, Err(ProtectionError::InsecureAccess)));
        }
    }
    assert!(matches!(
        require_access(1000, 1001, 0o600, Kind::File),
        Err(ProtectionError::WrongOwner)
    ));
}

#[test]
fn native_binding_protection_does_not_infer_filesystem_support_from_metadata() {
    require_filesystem(Ok(EXT_FAMILY)).unwrap();
    for kind in [
        0,
        rustix::fs::NFS_SUPER_MAGIC,
        rustix::fs::PROC_SUPER_MAGIC,
        0x6573_5546,
        0x794c_7630,
    ] {
        assert!(matches!(
            require_filesystem(Ok(kind)),
            Err(ProtectionError::UnsupportedProtection)
        ));
    }
    let result = require_filesystem(Err(io::ErrorKind::PermissionDenied.into()));
    assert!(
        matches!(result, Err(ProtectionError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied)
    );
}

#[test]
fn native_binding_protection_rechecks_original_directory_bindings_and_modes() {
    let fixture = Scratch::created("protection-directory-binding");
    for name in ["original", "other"] {
        fs::create_dir(fixture.join(name)).unwrap();
        fs::set_permissions(fixture.join(name), fs::Permissions::from_mode(0o700)).unwrap();
    }
    let alias = fixture.join("alias");
    symlink("original", &alias).unwrap();
    let directory = NativeDirectory::open(&alias).unwrap();
    let user = InvocationUser::capture();
    if rustix::fs::fstatfs(&directory.directory().0)
        .unwrap()
        .f_type
        != EXT_FAMILY
    {
        assert!(matches!(
            user.check_directory(&directory),
            Err(ProtectionError::UnsupportedProtection)
        ));
        return;
    }
    user.check_directory(&directory).unwrap();
    fs::set_permissions(fixture.join("original"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        user.check_directory(&directory),
        Err(ProtectionError::InsecureAccess)
    ));
    fs::set_permissions(fixture.join("original"), fs::Permissions::from_mode(0o700)).unwrap();
    user.check_directory(&directory).unwrap();
    fs::remove_file(&alias).unwrap();
    symlink("other", &alias).unwrap();
    assert!(matches!(
        user.check_directory(&directory),
        Err(ProtectionError::Identity(_))
    ));
}

fn access_acl(owner: u32, mask: u16) -> Vec<u8> {
    let mut bytes = 2_u32.to_le_bytes().to_vec();
    for (tag, permissions, id) in [
        (1_u16, 6_u16, u32::MAX),
        (2, 6, owner),
        (4, 0, u32::MAX),
        (16, mask, u32::MAX),
        (32, 0, u32::MAX),
    ] {
        bytes.extend_from_slice(&tag.to_le_bytes());
        bytes.extend_from_slice(&permissions.to_le_bytes());
        bytes.extend_from_slice(&id.to_le_bytes());
    }
    bytes
}

#[test]
fn native_binding_protection_checks_masked_posix_acl_modes() {
    let fixture = Scratch::created("protection-posix-acl");
    let file = private_file(&fixture).unwrap();
    let user = InvocationUser::capture();
    if rustix::fs::fstatfs(&file).unwrap().f_type != EXT_FAMILY {
        assert!(matches!(
            user.check_file(&file),
            Err(ProtectionError::UnsupportedProtection)
        ));
        return;
    }
    let result = rustix::fs::fsetxattr(
        &file,
        "system.posix_acl_access",
        &access_acl(user.uid, 0),
        rustix::fs::XattrFlags::empty(),
    );
    match result {
        Ok(()) => {
            assert_eq!(file.metadata().unwrap().mode() & 0o7777, 0o600);
            user.check_file(&file).unwrap();
            rustix::fs::fsetxattr(
                &file,
                "system.posix_acl_access",
                &access_acl(user.uid, 6),
                rustix::fs::XattrFlags::empty(),
            )
            .unwrap();
            assert_eq!(file.metadata().unwrap().mode() & 0o7777, 0o660);
            assert!(matches!(
                user.check_file(&file),
                Err(ProtectionError::InsecureAccess)
            ));
        }
        Err(error) => {
            assert_eq!(error, rustix::io::Errno::OPNOTSUPP);
            user.check_file(&file).unwrap();
        }
    }
}

#[test]
fn native_binding_protection_refuses_a_directory_in_the_regular_file_slot() {
    let fixture = Scratch::created("protection-file-kind");
    fs::set_permissions(&fixture, fs::Permissions::from_mode(0o700)).unwrap();
    let file = File::open(&fixture).unwrap();
    let user = InvocationUser::capture();
    if rustix::fs::fstatfs(&file).unwrap().f_type == EXT_FAMILY {
        assert!(matches!(
            user.check_file(&file),
            Err(ProtectionError::WrongKind)
        ));
    } else {
        assert!(matches!(
            user.check_file(&file),
            Err(ProtectionError::UnsupportedProtection)
        ));
    }
}

#[test]
fn native_binding_protection_classifies_actual_held_objects_without_a_parent_assumption() {
    let user = InvocationUser::capture();
    let file = File::open("/proc/self/stat").unwrap();
    assert!(matches!(
        user.check_file(&file),
        Err(ProtectionError::UnsupportedProtection)
    ));
    let directory = NativeDirectory::open(Path::new("/proc/self")).unwrap();
    assert!(matches!(
        user.check_directory(&directory),
        Err(ProtectionError::UnsupportedProtection)
    ));
}
