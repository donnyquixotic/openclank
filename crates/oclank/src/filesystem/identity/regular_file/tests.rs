use super::*;
use crate::fixture::Scratch;
use rustix::fs::{Mode, OFlags};
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt as _;

fn file_fixture() -> (Scratch, File, MountIdentity) {
    let fixture = Scratch::created("regular-file-facts");
    fs::write(fixture.join("file"), b"fixture").unwrap();
    let file = File::open(fixture.join("file")).unwrap();
    let native = rustix::fs::statx(&file, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID).unwrap();
    let expected = mount_identity(&native).unwrap();
    (fixture, file, expected)
}

#[test]
fn regular_file_facts_accept_ordinary_modes_and_require_exact_mount_values() {
    let (_fixture, file, expected) = file_fixture();
    if rustix::fs::fstatfs(&file).unwrap().f_type != 0xef53 {
        assert!(matches!(
            regular_file_stamp(&file, expected),
            Err(RegularFileError::Unsupported)
        ));
        return;
    }
    for mode in [0o000, 0o444, 0o600, 0o644, 0o666, 0o755] {
        file.set_permissions(fs::Permissions::from_mode(mode))
            .unwrap();
        assert_eq!(regular_file_stamp(&file, expected).unwrap().byte_len(), 7);
    }
    for wrong in [
        MountIdentity {
            id: expected.id ^ 1,
            ..expected
        },
        MountIdentity {
            major: expected.major ^ 1,
            ..expected
        },
        MountIdentity {
            minor: expected.minor ^ 1,
            ..expected
        },
    ] {
        assert!(matches!(
            regular_file_stamp(&file, wrong),
            Err(RegularFileError::ChangedMount)
        ));
    }
}

#[test]
fn regular_file_facts_refuse_multiple_links_and_unlinked_live_handles() {
    let (fixture, file, expected) = file_fixture();
    fs::hard_link(fixture.join("file"), fixture.join("alias")).unwrap();
    assert!(matches!(
        regular_file_stamp(&file, expected),
        Err(RegularFileError::MultipleLinks)
    ));
    fs::remove_file(fixture.join("alias")).unwrap();
    require_regular(&rustix::fs::fstat(&file).unwrap()).unwrap();
    fs::remove_file(fixture.join("file")).unwrap();
    assert!(matches!(
        regular_file_stamp(&file, expected),
        Err(RegularFileError::MultipleLinks)
    ));
}

#[test]
fn regular_file_facts_refuse_directory_and_fifo_metadata_before_content_open() {
    let (fixture, _file, expected) = file_fixture();
    let directory = File::open(fixture.as_ref()).unwrap();
    assert!(matches!(
        regular_file_stamp(&directory, expected),
        Err(RegularFileError::WrongKind)
    ));
    rustix::fs::mkfifoat(&directory, "fifo", Mode::RUSR | Mode::WUSR).unwrap();
    let fifo = rustix::fs::openat(
        &directory,
        "fifo",
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    assert!(matches!(
        regular_file_stamp(&fifo, expected),
        Err(RegularFileError::WrongKind)
    ));
}

#[test]
fn regular_file_facts_require_explicit_native_mask_and_supported_filesystem() {
    let (_fixture, file, _expected) = file_fixture();
    let mut native = rustix::fs::statx(&file, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID).unwrap();
    native.stx_mask |= StatxFlags::MNT_ID.bits();
    native.stx_mnt_id = u64::MAX;
    native.stx_dev_major = u32::MAX;
    native.stx_dev_minor = u32::MAX;
    assert_eq!(
        mount_identity(&native).unwrap(),
        MountIdentity {
            id: u64::MAX,
            major: u32::MAX,
            minor: u32::MAX
        }
    );
    native.stx_mask &= !StatxFlags::MNT_ID.bits();
    assert!(matches!(
        mount_identity(&native),
        Err(RegularFileError::Unsupported)
    ));
    require_filesystem(0xef53).unwrap();
    for magic in [0, 0x9fa0, 0x6969, 0x517b, 0x6573_5546, 0x794c_7630] {
        assert!(matches!(
            require_filesystem(magic),
            Err(RegularFileError::Unsupported)
        ));
    }
}

#[test]
fn regular_file_stamps_keep_full_times_size_mode_and_ignore_only_atime() {
    let (_fixture, file, _expected) = file_fixture();
    let before = ChangeStamp::from_metadata(rustix::fs::fstat(&file).unwrap()).unwrap();
    for changed in 0..6 {
        let mut metadata = rustix::fs::fstat(&file).unwrap();
        match changed {
            0 => metadata.st_size += 1,
            1 => metadata.st_mtime ^= 1,
            2 => metadata.st_mtime_nsec ^= 1,
            3 => metadata.st_ctime ^= 1,
            4 => metadata.st_ctime_nsec ^= 1,
            5 => metadata.st_mode ^= 0o100,
            _ => unreachable!(),
        }
        let changed = ChangeStamp::from_metadata(metadata).unwrap();
        assert!(before != changed);
        assert!(matches!(
            finish_stamp(
                &ChangeStamp::from_metadata(rustix::fs::fstat(&file).unwrap()).unwrap(),
                metadata
            ),
            Err(RegularFileError::Changed)
        ));
    }
    let mut atime = rustix::fs::fstat(&file).unwrap();
    atime.st_atime ^= 1;
    atime.st_atime_nsec ^= 1;
    assert!(before == ChangeStamp::from_metadata(atime).unwrap());
    finish_stamp(&before, atime).unwrap();
    let mut invalid = rustix::fs::fstat(&file).unwrap();
    invalid.st_size = -1;
    assert!(matches!(
        ChangeStamp::from_metadata(invalid),
        Err(RegularFileError::InvalidSize)
    ));
    for links in [0, 2] {
        let mut linked = rustix::fs::fstat(&file).unwrap();
        linked.st_nlink = links;
        let before = ChangeStamp::from_metadata(rustix::fs::fstat(&file).unwrap()).unwrap();
        assert!(matches!(
            finish_stamp(&before, linked),
            Err(RegularFileError::MultipleLinks)
        ));
    }
}

mod controls;
