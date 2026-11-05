use super::*;
use crate::filesystem::identity::{IdentityError, name_profile::directory_mount};
use crate::fixture::Scratch;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;

#[test]
fn directory_name_profile_requires_ext_and_the_actual_raw_case_flag() {
    require_filesystem(EXT_FAMILY).unwrap();
    for magic in [0, 0x6969, 0x517b, 0x6573_5546, 0x794c_7630] {
        assert!(matches!(
            require_filesystem(magic),
            Err(NameProfileError::Unsupported)
        ));
    }
    require_flags(0).unwrap();
    assert!(matches!(
        require_flags(0x4000_0000),
        Err(NameProfileError::Unsupported)
    ));
    require_flags(0x2000_0000).unwrap();
    for shift in 0..32 {
        let flags = 1_u32 << shift;
        assert_eq!(require_flags(flags).is_ok(), flags & CASE_FOLD == 0);
        assert!(matches!(
            require_flags(flags | CASE_FOLD),
            Err(NameProfileError::Unsupported)
        ));
    }
}

#[test]
fn directory_name_profile_requires_mount_mask_and_preserves_native_mount_device_values() {
    let fixture = Scratch::created("directory-name-mount");
    let directory = NativeDirectory::open(&fixture).unwrap();
    let mut metadata = rustix::fs::statx(
        &directory.directory().0,
        "",
        AtFlags::EMPTY_PATH,
        StatxFlags::MNT_ID,
    )
    .unwrap();
    metadata.stx_mask |= StatxFlags::MNT_ID.bits();
    metadata.stx_mnt_id = u64::MAX;
    metadata.stx_dev_major = u32::MAX;
    metadata.stx_dev_minor = 17;
    assert_eq!(
        mount_identity(&metadata).unwrap(),
        MountIdentity {
            id: u64::MAX,
            major: u32::MAX,
            minor: 17
        }
    );
    metadata.stx_mask &= !StatxFlags::MNT_ID.bits();
    assert!(matches!(
        mount_identity(&metadata),
        Err(NameProfileError::Unsupported)
    ));
}

#[test]
fn directory_name_profile_queries_held_shared_directories_without_private_file_requirements() {
    let fixture = Scratch::created("directory-name-native");
    fs::create_dir(fixture.join("root")).unwrap();
    fs::create_dir(fixture.join("root/child")).unwrap();
    let root = NativeDirectory::open(&fixture.join("root")).unwrap();
    let child = root.open_child(std::ffi::OsStr::new("child")).unwrap();
    let actual = rustix::fs::fstatfs(&root.directory().0).unwrap();
    if actual.f_type != EXT_FAMILY {
        assert!(matches!(
            directory_mount(&root),
            Err(NameProfileError::Unsupported)
        ));
        return;
    }
    assert!(rustix::fs::fstat(&root.directory().0).unwrap().st_nlink > 1);
    let expected = mount(&root.directory().0).unwrap();
    for mode in [0o755, 0o775, 0o777] {
        fs::set_permissions(fixture.join("root"), fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(directory_mount(&root).unwrap(), expected);
        assert_eq!(directory_mount(&child).unwrap(), expected);
    }
    let readable = root.directory().0.open(".").unwrap().into_std();
    assert_eq!(mount(&readable).unwrap(), expected);
    require_flags(rustix::fs::ioctl_getflags(&readable).unwrap().bits()).unwrap();
}

#[test]
fn directory_name_profile_refuses_changed_original_names_even_on_the_same_mount() {
    let fixture = Scratch::created("directory-name-changed");
    fs::create_dir(fixture.join("root")).unwrap();
    let root = NativeDirectory::open(&fixture.join("root")).unwrap();
    fs::rename(fixture.join("root"), fixture.join("moved")).unwrap();
    fs::create_dir(fixture.join("root")).unwrap();
    assert!(matches!(
        directory_mount(&root),
        Err(NameProfileError::Identity(IdentityError::Changed))
    ));
}
