use std::fs::{self, OpenOptions};
use std::io::{Seek, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use super::*;
use crate::fixture::Scratch;

fn private_file(fixture: &Scratch) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(fixture.join("old"))
}

#[test]
fn retired_file_protection_requires_zero_links_without_weakening_named_file_protection() {
    let fixture = Scratch::created("retired-file-links");
    let mut file = private_file(&fixture).unwrap();
    file.write_all(b"original bytes").unwrap();
    let position = file.stream_position().unwrap();
    let user = InvocationUser::capture();
    if rustix::fs::fstatfs(&file).unwrap().f_type != EXT_FAMILY {
        assert!(matches!(
            user.check_retired_file(&file),
            Err(ProtectionError::UnsupportedProtection)
        ));
        return;
    }
    assert!(matches!(
        user.check_retired_file(&file),
        Err(ProtectionError::RetiredFileLinked)
    ));
    user.check_file(&file).unwrap();
    fs::hard_link(fixture.join("old"), fixture.join("alias")).unwrap();
    assert_eq!(file.metadata().unwrap().nlink(), 2);
    assert!(matches!(
        user.check_retired_file(&file),
        Err(ProtectionError::RetiredFileLinked)
    ));
    assert!(matches!(
        user.check_file(&file),
        Err(ProtectionError::MultipleLinks)
    ));
    fs::remove_file(fixture.join("old")).unwrap();
    assert_eq!(file.metadata().unwrap().nlink(), 1);
    assert!(matches!(
        user.check_retired_file(&file),
        Err(ProtectionError::RetiredFileLinked)
    ));
    fs::remove_file(fixture.join("alias")).unwrap();
    assert_eq!(file.metadata().unwrap().nlink(), 0);
    for mode in [0o400, 0o600] {
        file.set_permissions(fs::Permissions::from_mode(mode))
            .unwrap();
        user.check_retired_file(&file).unwrap();
        assert!(matches!(
            user.check_file(&file),
            Err(ProtectionError::MultipleLinks)
        ));
    }
    assert_eq!(file.stream_position().unwrap(), position);
    assert_eq!(
        file.metadata().unwrap().len(),
        b"original bytes".len() as u64
    );
}

#[test]
fn retired_file_protection_repeats_captured_owner_and_private_access_checks_on_detached_objects() {
    let fixture = Scratch::created("retired-file-access");
    let file = private_file(&fixture).unwrap();
    let user = InvocationUser::capture();
    fs::remove_file(fixture.join("old")).unwrap();
    if rustix::fs::fstatfs(&file).unwrap().f_type != EXT_FAMILY {
        assert!(matches!(
            user.check_retired_file(&file),
            Err(ProtectionError::UnsupportedProtection)
        ));
        return;
    }
    let wrong = InvocationUser {
        uid: file.metadata().unwrap().uid().checked_add(1).unwrap(),
    };
    assert!(matches!(
        wrong.check_retired_file(&file),
        Err(ProtectionError::WrongOwner)
    ));
    for mode in [0o644, 0o666, 0o660, 0o604, 0o601, 0o640, 0] {
        file.set_permissions(fs::Permissions::from_mode(mode))
            .unwrap();
        assert!(
            matches!(
                user.check_retired_file(&file),
                Err(ProtectionError::InsecureAccess)
            ),
            "{mode:o}"
        );
    }
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .unwrap();
    user.check_retired_file(&file).unwrap();
}

#[test]
fn retired_file_protection_classifies_the_actual_held_object_and_refuses_wrong_kinds() {
    let fixture = Scratch::created("retired-file-kind");
    fs::set_permissions(&fixture, fs::Permissions::from_mode(0o700)).unwrap();
    let directory = File::open(&fixture).unwrap();
    let user = InvocationUser::capture();
    if rustix::fs::fstatfs(&directory).unwrap().f_type == EXT_FAMILY {
        assert!(matches!(
            user.check_retired_file(&directory),
            Err(ProtectionError::WrongKind)
        ));
    } else {
        assert!(matches!(
            user.check_retired_file(&directory),
            Err(ProtectionError::UnsupportedProtection)
        ));
    }
    let unsupported = File::open("/proc/self/stat").unwrap();
    assert!(matches!(
        user.check_retired_file(&unsupported),
        Err(ProtectionError::UnsupportedProtection)
    ));
}
