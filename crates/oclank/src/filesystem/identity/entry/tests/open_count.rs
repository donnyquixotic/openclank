use super::super::{NativeDirectory, open_entry};
use crate::filesystem::identity::directory_open::counter::{OpenCountScope, OpenCounts};
use crate::fixture::Scratch;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;

#[test]
fn generic_entry_counter_includes_directory_file_link_and_failed_native_lookups() {
    let scratch = Scratch::created("generic-entry-open-count");
    fs::create_dir(scratch.join("directory")).unwrap();
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    symlink("directory", scratch.join("alias")).unwrap();
    let parent = NativeDirectory::open(&scratch).unwrap();
    let scope = OpenCountScope::start().unwrap();
    let _directory = crate::filesystem::identity::directory_open::ambient(&scratch).unwrap();
    for (name, kind) in [
        ("directory", rustix::fs::FileType::Directory),
        ("file", rustix::fs::FileType::RegularFile),
        ("alias", rustix::fs::FileType::Symlink),
    ] {
        let fd = open_entry(&parent, OsStr::new(name)).unwrap();
        assert_eq!(
            rustix::fs::FileType::from_raw_mode(rustix::fs::fstat(&fd).unwrap().st_mode),
            kind
        );
    }
    assert_eq!(
        open_entry(&parent, OsStr::new("missing")).unwrap_err(),
        rustix::io::Errno::NOENT
    );
    assert_eq!(
        open_entry(&parent, OsStr::new("file/child")).unwrap_err(),
        rustix::io::Errno::NOTDIR
    );
    assert_eq!(
        open_entry(&parent, OsStr::from_bytes(b"bad\0name")).unwrap_err(),
        rustix::io::Errno::INVAL
    );
    let counts = scope.finish_counts().unwrap();
    assert_eq!(
        counts,
        OpenCounts {
            directories: 1,
            entries: 5
        }
    );
    assert_eq!(counts.directory_upper_bound(), 6);
}

#[test]
fn generic_entry_counts_stay_with_the_thread_and_clear_after_drop_and_unwind() {
    let scratch = Scratch::created("generic-entry-scope");
    let parent = NativeDirectory::open(&scratch).unwrap();
    let scope = OpenCountScope::start().unwrap();
    let other = std::sync::Arc::clone(&parent);
    let counts = std::thread::spawn(move || {
        let scope = OpenCountScope::start().unwrap();
        assert!(open_entry(&other, OsStr::new("missing")).is_err());
        scope.finish_counts().unwrap()
    })
    .join()
    .unwrap();
    assert_eq!(
        counts,
        OpenCounts {
            directories: 0,
            entries: 1
        }
    );
    assert_eq!(scope.finish_counts().unwrap(), OpenCounts::default());
    let scope = OpenCountScope::start().unwrap();
    assert!(open_entry(&parent, OsStr::new("missing")).is_err());
    drop(scope);
    assert_eq!(
        OpenCountScope::start().unwrap().finish_counts().unwrap(),
        OpenCounts::default()
    );
    assert!(
        std::panic::catch_unwind(|| {
            let _scope = OpenCountScope::start().unwrap();
            assert!(open_entry(&parent, OsStr::new("missing")).is_err());
            panic!("generic entry counter unwind fixture");
        })
        .is_err()
    );
    assert_eq!(
        OpenCountScope::start().unwrap().finish_counts().unwrap(),
        OpenCounts::default()
    );
}
