use super::*;
use crate::filesystem::identity::native::NativeDirectory;
use crate::fixture::Scratch;
use counter::{CounterError, OpenCountScope};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;

#[test]
fn directory_open_boundaries_count_each_native_call_and_preserve_metadata_and_sync_handles() {
    let scratch = Scratch::created("directory-open-boundaries");
    fs::create_dir(scratch.join("child")).unwrap();
    let scope = OpenCountScope::start().unwrap();
    let directory = ambient(&scratch).unwrap();
    let selected = child(&directory, OsStr::new("child")).unwrap();
    let selected_parent = parent(&selected).unwrap();
    let readable = readable(&selected).unwrap();
    let root = rustix::fs::fstat(&directory.0).unwrap();
    let observed = rustix::fs::fstat(&selected_parent.0).unwrap();
    assert_eq!(
        (root.st_dev, root.st_ino),
        (observed.st_dev, observed.st_ino)
    );
    for descriptor in [&directory.0, &selected.0, &selected_parent.0] {
        assert!(
            rustix::fs::fcntl_getfl(descriptor)
                .unwrap()
                .contains(rustix::fs::OFlags::PATH | rustix::fs::OFlags::DIRECTORY)
        );
        assert!(
            rustix::io::fcntl_getfd(descriptor)
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC)
        );
        assert!(rustix::io::read(descriptor, &mut [0]).is_err());
    }
    assert!(
        !rustix::fs::fcntl_getfl(&readable)
            .unwrap()
            .contains(rustix::fs::OFlags::PATH)
    );
    assert!(
        rustix::io::fcntl_getfd(&readable)
            .unwrap()
            .contains(rustix::io::FdFlags::CLOEXEC)
    );
    let child_stat = rustix::fs::fstat(&selected.0).unwrap();
    let read_stat = rustix::fs::fstat(&readable).unwrap();
    assert_eq!(
        (child_stat.st_dev, child_stat.st_ino),
        (read_stat.st_dev, read_stat.st_ino)
    );
    readable.sync_all().unwrap();
    assert_eq!(scope.finish().unwrap(), 4);
}

#[test]
fn directory_open_boundaries_follow_ambient_aliases_refuse_child_links_and_count_failures() {
    let scratch = Scratch::created("directory-open-links");
    fs::create_dir(scratch.join("real")).unwrap();
    symlink("real", scratch.join("alias")).unwrap();
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    let directory = ambient(&scratch).unwrap();
    let scope = OpenCountScope::start().unwrap();
    let selected = ambient(&scratch.join("alias")).unwrap();
    assert!(rustix::fs::fstat(&selected.0).unwrap().st_ino != 0);
    assert!(child(&directory, OsStr::new("alias")).is_err());
    assert!(child(&directory, OsStr::new("missing")).is_err());
    assert!(ambient(&scratch.join("file")).is_err());
    assert!(ambient(Path::new(OsStr::from_bytes(b"invalid\0path"))).is_err());
    assert_eq!(scope.finish().unwrap(), 4);
}

#[test]
fn directory_open_counters_are_thread_scoped_and_clear_after_drop_or_unwind() {
    let scratch = Scratch::created("directory-open-count-scope");
    let scope = OpenCountScope::start().unwrap();
    assert!(matches!(
        OpenCountScope::start(),
        Err(CounterError::AlreadyActive)
    ));
    let path = scratch.as_ref().to_owned();
    let other = std::thread::spawn(move || {
        let scope = OpenCountScope::start().unwrap();
        ambient(&path).unwrap();
        scope.finish().unwrap()
    })
    .join()
    .unwrap();
    assert_eq!(other, 1);
    ambient(&scratch).unwrap();
    assert_eq!(scope.finish().unwrap(), 1);
    let scope = OpenCountScope::start().unwrap();
    ambient(&scratch).unwrap();
    drop(scope);
    assert_eq!(OpenCountScope::start().unwrap().finish().unwrap(), 0);
    assert!(
        std::panic::catch_unwind(|| {
            let _scope = OpenCountScope::start().unwrap();
            panic!("counter unwind fixture");
        })
        .is_err()
    );
    assert_eq!(OpenCountScope::start().unwrap().finish().unwrap(), 0);
}

#[test]
fn directory_open_boundaries_include_original_selection_canonical_and_sync_reopens() {
    let scratch = Scratch::created("directory-open-originals");
    let scope = OpenCountScope::start().unwrap();
    let directory = NativeDirectory::open(&scratch).unwrap();
    assert!(scope.finish().unwrap() >= 2);
    let scope = OpenCountScope::start().unwrap();
    directory.recheck().unwrap();
    assert_eq!(
        scope.finish().unwrap(),
        2 * directory.local_directory_opens()
    );
    let scope = OpenCountScope::start().unwrap();
    directory.sync_all().unwrap();
    assert_eq!(
        scope.finish().unwrap(),
        4 * directory.local_directory_opens() + 1
    );
}
