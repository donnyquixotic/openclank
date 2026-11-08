use super::*;
use crate::filesystem::identity::{
    IdentityError, VerificationError, name_profile::directory_mount,
};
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

#[test]
fn directory_name_profile_frame_has_one_pair_of_identity_sweeps_and_one_readable_open() {
    use crate::filesystem::identity::directory_open::counter::OpenCountScope;

    for depth in [1_u64, 8] {
        let scratch = Scratch::created("name-profile-frame-count");
        let setup = OpenCountScope::start().unwrap();
        let mut leaf = NativeDirectory::open(&scratch).unwrap();
        for _ in 1..depth {
            fs::create_dir(leaf.canonical_path().join("d")).unwrap();
            leaf = leaf.open_child(std::ffi::OsStr::new("d")).unwrap();
        }
        assert!(setup.finish().unwrap() >= 2 * depth);
        let scope = OpenCountScope::start().unwrap();
        let observed = directory_mount(&leaf);
        let count = scope.finish().unwrap();
        let actual = rustix::fs::fstatfs(&leaf.directory().0).unwrap();
        if actual.f_type == EXT_FAMILY {
            assert_eq!(observed.unwrap(), mount(&leaf.directory().0).unwrap());
            assert_eq!(count, 2 * leaf.local_directory_opens() * depth + 1);
        } else {
            assert!(matches!(observed, Err(NameProfileError::Unsupported)));
            assert_eq!(count, 2 * depth);
            assert_ne!(
                std::env::var("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").as_deref(),
                Ok("1")
            );
        }
    }
}

#[test]
fn directory_name_profile_frame_discards_real_query_result_after_original_alias_changes() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::created("name-profile-frame-closing");
    fs::create_dir(scratch.join("original")).unwrap();
    fs::create_dir(scratch.join("other")).unwrap();
    symlink("original", scratch.join("alias")).unwrap();
    let root = NativeDirectory::open(&scratch.join("alias")).unwrap();
    if rustix::fs::fstatfs(&root.directory().0).unwrap().f_type != EXT_FAMILY {
        assert!(matches!(
            directory_mount(&root),
            Err(NameProfileError::Unsupported)
        ));
        assert_ne!(
            std::env::var("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").as_deref(),
            Ok("1")
        );
        return;
    }
    let result = graph::verify(&root, |checked| {
        let observed = directory_mount_within(&checked, &root)?;
        fs::remove_file(scratch.join("alias")).unwrap();
        symlink("other", scratch.join("alias")).unwrap();
        Ok::<_, NameProfileError>(observed)
    });
    assert!(matches!(
        result,
        Err(NameProfileError::Identity(IdentityError::Changed))
    ));
}

#[test]
fn directory_name_profile_frame_rejects_foreign_readable_handles_and_native_flag_faults() {
    use crate::filesystem::identity::directory_open::counter::OpenCountScope;

    let scratch = Scratch::created("name-profile-frame-query");
    fs::create_dir(scratch.join("original")).unwrap();
    fs::create_dir(scratch.join("other")).unwrap();
    let root = NativeDirectory::open(&scratch.join("original")).unwrap();
    let other = NativeDirectory::open(&scratch.join("other")).unwrap();
    if rustix::fs::fstatfs(&root.directory().0).unwrap().f_type != EXT_FAMILY {
        assert!(matches!(
            directory_mount(&root),
            Err(NameProfileError::Unsupported)
        ));
        assert_ne!(
            std::env::var("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").as_deref(),
            Ok("1")
        );
        return;
    }
    let scope = OpenCountScope::start().unwrap();
    let result = graph::verify(&root, |checked| directory_mount_within(&checked, &other));
    assert!(matches!(
        result,
        Err(NameProfileError::Identity(IdentityError::Verification(
            VerificationError::MissingDependency
        )))
    ));
    assert_eq!(scope.finish().unwrap(), root.local_directory_opens());
    let scope = OpenCountScope::start().unwrap();
    let result = graph::verify(&root, |checked| {
        directory_mount_query(
            &checked,
            &root,
            |_| directory_open::readable(other.directory()),
            flags,
            |fd| mount(&fd),
        )
    });
    assert!(matches!(result, Err(NameProfileError::Changed)));
    assert_eq!(scope.finish().unwrap(), root.local_directory_opens() + 1);
    let scope = OpenCountScope::start().unwrap();
    let result = graph::verify(&root, |checked| {
        directory_mount_query(
            &checked,
            &root,
            directory_open::readable,
            |readable| Ok(flags(readable)? | CASE_FOLD),
            |fd| mount(&fd),
        )
    });
    assert!(matches!(result, Err(NameProfileError::Unsupported)));
    assert_eq!(scope.finish().unwrap(), root.local_directory_opens() + 1);
    let scope = OpenCountScope::start().unwrap();
    let result = graph::verify(&root, |checked| {
        directory_mount_query(
            &checked,
            &root,
            directory_open::readable,
            |readable| {
                flags(readable)?;
                Err(io::Error::from(io::ErrorKind::PermissionDenied).into())
            },
            |fd| mount(&fd),
        )
    });
    assert!(
        matches!(result, Err(NameProfileError::Io(error)) if error.kind() == io::ErrorKind::PermissionDenied)
    );
    assert_eq!(scope.finish().unwrap(), root.local_directory_opens() + 1);
}

#[test]
fn directory_name_profile_frame_rejects_changed_readable_and_closing_held_mount_queries() {
    use crate::filesystem::identity::directory_open::counter::OpenCountScope;

    let scratch = Scratch::created("name-profile-frame-mount");
    let root = NativeDirectory::open(&scratch).unwrap();
    if rustix::fs::fstatfs(&root.directory().0).unwrap().f_type != EXT_FAMILY {
        assert!(matches!(
            directory_mount(&root),
            Err(NameProfileError::Unsupported)
        ));
        assert_ne!(
            std::env::var("OPENCLANK_TEST_REQUIRE_MOUNT_PROFILE").as_deref(),
            Ok("1")
        );
        return;
    }
    for changed_query in [2, 3] {
        let mut calls = 0;
        let scope = OpenCountScope::start().unwrap();
        let result = graph::verify(&root, |checked| {
            directory_mount_query(&checked, &root, directory_open::readable, flags, |fd| {
                let mut observed = mount(&fd)?;
                calls += 1;
                if calls == changed_query {
                    observed.id ^= 1;
                }
                Ok(observed)
            })
        });
        assert!(matches!(result, Err(NameProfileError::Changed)));
        assert_eq!(calls, changed_query);
        assert_eq!(scope.finish().unwrap(), root.local_directory_opens() + 1);
    }
}

mod controls;
