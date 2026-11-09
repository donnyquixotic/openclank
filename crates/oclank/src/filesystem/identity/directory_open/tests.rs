use super::*;
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::native::graph;
use crate::fixture::Scratch;
use counter::{CounterError, FrameMark, OpenCountScope};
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

#[test]
fn directory_open_counters_charge_regular_file_opens_their_worst_case_attempts() {
    let scratch = Scratch::created("directory-open-regular");
    fs::write(scratch.join("file"), b"unread fixture").unwrap();
    fs::create_dir(scratch.join("directory")).unwrap();
    let root = Directory::open(&scratch).unwrap();
    let scope = OpenCountScope::start().unwrap();
    root.open_regular(Path::new("file")).unwrap();
    assert!(root.open_regular(Path::new("missing")).is_err());
    assert!(root.open_regular(Path::new("directory")).is_err());
    assert_eq!(
        scope.finish_counts().unwrap(),
        counter::OpenCounts {
            directories: 0,
            entries: 3 * counter::CAP_STD_NAME_ATTEMPTS
        }
    );
}

#[test]
fn cap_std_name_attempts_describe_the_pinned_cap_primitives_release() {
    // The charge restates this release's retry and fallback loop; a new release needs that
    // loop reviewed before this pin moves.
    let lock = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock"));
    assert_eq!(lock.matches("name = \"cap-primitives\"\n").count(), 1);
    assert!(lock.contains("name = \"cap-primitives\"\nversion = \"4.0.3\"\n"));
    assert_eq!(counter::CAP_STD_NAME_ATTEMPTS, 4 + 1);
}

#[test]
fn cut_ledger_records_each_frame_once_into_the_scope_it_started_in() {
    let scratch = Scratch::created("directory-open-ledger");
    let scope = OpenCountScope::start().unwrap();
    let outer = FrameMark::start(2);
    ambient(&scratch).unwrap();
    let inner = FrameMark::start(5);
    ambient(&scratch).unwrap();
    inner.finish();
    outer.finish();
    let cuts = scope.finish_measured().unwrap().cuts;
    assert_eq!(cuts.frames, 2);
    assert_eq!(cuts.frame_nodes, 7);
    assert_eq!(cuts.largest_frame, 5);
    assert_eq!(cuts.nested_frames, 1);
    assert_eq!(cuts.frame_opens, 2);
    assert_eq!(cuts.frames_over_bound, 0);

    let unscoped = FrameMark::start(1);
    let scope = OpenCountScope::start().unwrap();
    unscoped.finish();
    let earlier = FrameMark::start(1);
    drop(scope);
    let scope = OpenCountScope::start().unwrap();
    earlier.finish();
    let next = FrameMark::start(1);
    next.finish();
    let cuts = scope.finish_measured().unwrap().cuts;
    assert_eq!((cuts.frames, cuts.nested_frames), (1, 0));
}

#[test]
fn cut_ledger_flags_a_frame_whose_own_opens_exceed_its_affine_bound() {
    let scratch = Scratch::created("directory-open-bound");
    for (nodes, opens, over) in [(0, 32, 0), (0, 33, 1), (1, 40, 0), (1, 41, 1)] {
        let scope = OpenCountScope::start().unwrap();
        let mark = FrameMark::start(nodes);
        for _ in 0..opens {
            ambient(&scratch).unwrap();
        }
        mark.finish();
        let cuts = scope.finish_measured().unwrap().cuts;
        assert_eq!(cuts.frames_over_bound, over, "{nodes} nodes, {opens} opens");
    }
}

#[test]
fn cut_ledger_records_failed_graph_frames_and_attempted_directory_syncs() {
    let scratch = Scratch::created("directory-open-failed-frame");
    let directory = NativeDirectory::open(&scratch).unwrap();
    let scope = OpenCountScope::start().unwrap();
    let failed: Result<(), IdentityError> =
        graph::verify(&directory, |_| Err(IdentityError::Changed));
    assert!(matches!(failed, Err(IdentityError::Changed)));
    directory.sync_all().unwrap();
    let cuts = scope.finish_measured().unwrap().cuts;
    assert_eq!(cuts.frames, 3);
    assert_eq!(cuts.largest_frame, 1);
    assert_eq!(cuts.nested_frames, 0);
    assert_eq!(cuts.directory_syncs, 1);
}
